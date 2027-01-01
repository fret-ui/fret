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
        let toast = Toast::new(if outcome.is_some() {
            "Pending"
        } else {
            message
        });
        let id = ui.base.push_toast(&mut ui.tree, viewport, toast).unwrap();
        if let Some(outcome) = outcome {
            assert!(
                ui.base
                    .settle_toast(&mut ui.tree, viewport, id, outcome, Toast::new(message),)
            );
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
    for (component, ty) in [("SecretPinInput", "String"), ("PinInput", "String")] {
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
    state code: String = ""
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
    metrics = metrics.with_root_font_size(metrics.root_font_size() * 2.);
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
                let image = CpuGoldenRenderer::default()
                    .capture(&ui)
                    .unwrap()
                    .into_image();
                let x = (r.x + r.width * 0.5) as u32;
                let y = r.y.round() as u32;
                let pixel = |y| image.pixel(x, y).unwrap();
                if theme == "high_contrast" {
                    assert_contrast(pixel(y - 3), pixel(y - 7));
                } else {
                    let ring = ui.tree.style(node).unwrap().decoration.unwrap();
                    assert_eq!(ring.ring_width, 3.);
                    assert_eq!(ring.ring_color.a, if theme == "dark" { 0.4 } else { 0.2 });
                    assert_ne!(pixel(y - 3), pixel(y - 7));
                    assert_contrast(pixel(y), pixel(y - 7));
                }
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
    let image = CpuGoldenRenderer::default()
        .capture(&ui)
        .unwrap()
        .into_image();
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
    for (label, role) in [
        ("A", SemanticsRole::MenuItem),
        ("B", SemanticsRole::MenuItemCheckBox),
        ("C", SemanticsRole::MenuItemRadio),
        ("D", SemanticsRole::MenuItem),
    ] {
        let id = only(&ui, Finder::Label(label).and(Finder::Role(role)));
        assert!(ui.tree.is_painted(id), "{label}");
        let r = required_bounds(&ui, id);
        assert!(r.height >= 44. && r.width >= 44., "{label}: {r:?}");
        entries += 1;
    }
    assert_eq!(entries, 4);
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
        let toast = fret_base::Toast::new(text)
            .with_action(Some(ui.store.action_interner_mut().intern("open")));
        ui.base.push_toast(&mut ui.tree, controller, toast).unwrap();
    }
    ui.pump(Duration::from_millis(300)).unwrap();
    for part in ["toast_action", "toast_dismiss", "trigger"] {
        let node = package_fixtures::endpoints(&ui, part)
            .find(|&id| ui.tree.is_painted(id))
            .unwrap();
        let r = required_bounds(&ui, node);
        if part == "toast_dismiss" {
            assert_eq!([r.width, r.height], [36.; 2]);
            for dy in [-3., 39.] {
                assert_eq!(
                    ui.tree.hit_test(ui.root(), [r.x + 18., r.y + dy]),
                    Some(node)
                );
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

fn assert_parked(ui: &mut FretTester) {
    use fret_core::WakeDemand;
    // Admit any layout-triggered animation frame request and expire pending deadlines.
    for _ in 0..4 {
        ui.tree.admit_anim_frame_requests(ui.root());
        match ui.pump(Duration::ZERO).unwrap().wake() {
            WakeDemand::Parked => break,
            WakeDemand::OneShotDeadline { deadline_ns } => {
                let wait = deadline_ns.saturating_sub(ui.tree.frame_monotonic_ns());
                assert!(wait <= 1_000_000_000);
                ui.tree.admit_anim_frame_requests(ui.root());
                ui.pump(Duration::from_nanos(wait) + Duration::from_millis(1))
                    .unwrap();
            }
            WakeDemand::ContinuousFrame => {
                ui.pump(Duration::from_millis(16)).unwrap();
            }
        }
    }
    for _ in 0..3 {
        ui.tree.admit_anim_frame_requests(ui.root());
        assert_eq!(
            ui.pump(Duration::from_millis(16)).unwrap().wake(),
            WakeDemand::Parked
        );
    }
    // The test driver also publishes diagnostics. Measure the retained renderer separately.
    use fret_core::paint::{PaintCache, extract_draw_list_unobserved};
    let root = ui.root();
    let scale = ui.scale_factor();
    let mut cache = PaintCache::new();
    let mut list = fret_render::DrawList::new();
    let mut paint = || {
        let (tree, text) = ui.tree_and_text_cache();
        extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
    };
    paint();
    paint();
    let (_, allocations) = fret_test::measure_allocations(|| {
        for _ in 0..8 {
            paint();
        }
    });
    assert_eq!(allocations, 0, "warmed paint must allocate 0 B");
}

#[test]
fn horizontal_tab_trays_fit_segments_and_span_underlines() {
    const SOURCE: &str = r#"@fret(1)
import { Tabs } from "@fret_ui/app"
export component Scene() {
    col(w: 480dp) {
        Tabs(variant: .VARIANT, selected: 1u64, items: [{ id: 1u64, label: "Overview" }, { id: 2u64, label: "History" }])
    }
}"#;
    for variant in ["Segmented", "Underline"] {
        let ui = SceneBuilder::new(&SOURCE.replace("VARIANT", variant), [480, 160]).mount();
        let tray = required_bounds(&ui, keyed(&ui, "tabs_list"));
        assert_eq!(required_bounds(&ui, keyed(&ui, "tabs")).width, 480.);
        if variant == "Underline" {
            assert_eq!(tray.width, 480.);
        } else {
            let end = package_fixtures::parts(&ui, "tab")
                .map(|tab| required_bounds(&ui, tab))
                .map(|r| r.x + r.width)
                .reduce(f32::max)
                .unwrap();
            assert!(
                (tray.x + tray.width - end - 3.).abs() <= 0.5,
                "{tray:?}, end {end}"
            );
        }
    }
}

#[test]
fn neutral_control_anatomy_and_contrast_only_chrome() {
    const SOURCE: &str = r#"@fret(1)
import { Button, Switch, Toggle, Tabs, ProgressBar, Input, PALETTE } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, pad: 16dp, gap: 8dp) @theme(apply: PALETTE) {
        Button(label: "Small", size: .Sm)
        Input(label: "Project")
        Switch(label: "Sync")
        Toggle(label: "Bold", checked: true, key: "bold")
        ProgressBar(value: 42.0)
        Tabs(selected: 1u64, items: [{ id: 1u64, label: "List" }, { id: 2u64, label: "Grid" }])
    }
}"#;
    for theme in ["light", "dark", "high_contrast"] {
        let high = theme == "high_contrast";
        let source = SOURCE.replace("PALETTE", theme);
        let touch = SceneBuilder::new(&source, [480, 460])
            .pointer_coarse()
            .mount();
        assert_eq!(required_bounds(&touch, keyed(&touch, "button")).height, 44.);
        let ui = SceneBuilder::new(&source, [480, 460]).mount();
        for (key, height, radius) in [
            ("button", 28., 8.),
            ("input_frame", 32., 10.),
            ("switch_thumb", 16., 8.),
            ("bold", 32., 10.),
        ] {
            let id = keyed(&ui, key);
            let rect = required_bounds(&ui, id);
            assert!((rect.height - height).abs() < 0.1, "{theme}/{key} {rect:?}");
            assert_eq!(
                ui.tree.style(id).unwrap().corners.top_left,
                radius,
                "{theme}/{key}"
            );
        }
        let track = required_bounds(&ui, keyed(&ui, "switch_track"));
        assert!(
            (track.width - 32.).abs() < 0.01 && (track.height - 18.4).abs() <= 0.5,
            "{track:?}"
        );
        let tray = keyed(&ui, "tabs_list");
        assert_eq!(ui.tree.style(tray).unwrap().corners.top_left, 10.);
        let tab = package_fixtures::parts(&ui, "tab").next().unwrap();
        assert_eq!(
            ui.tree.resolved_corners(tab).top_left,
            if high { 6. } else { 7. }
        );
        if !high {
            assert_eq!(required_bounds(&ui, tray).height, 32.);
        }
        let toggle = ui.tree.style(keyed(&ui, "bold")).unwrap();
        let inset = toggle
            .decoration
            .is_some_and(|d| d.shadows.iter().any(|s| s.inset() && s.spread() >= 2.));
        assert_eq!(inset, high, "{theme} toggle");
        let progress = package_fixtures::parts(&ui, "track")
            .find(|&id| ui.tree.key(id) != Some("switch_track"))
            .unwrap();
        let style = ui.tree.style(progress).unwrap();
        assert_eq!(required_bounds(&ui, progress).height, 8.);
        if high {
            assert!(style.border_width >= 1.);
            assert!(craft_harness::contrast_over(style.border_color, style.background) >= 3.);
        } else {
            assert_eq!(style.border_width, 0.);
        }
    }
}

#[test]
fn active_choice_and_command_use_one_accent_layer_and_skip_empty_hints() {
    for theme in ["light", "dark", "high_contrast"] {
        let high = theme == "high_contrast";
        for (control, body) in [
            (
                "Combobox",
                r#"Combobox(open: true, items: [{id: 1u64, label: "One"}, {id: 2u64, label: "Two"}])"#,
            ),
            (
                "CommandPalette",
                r#"CommandPalette(open <=> opened, items: [{id: 1u64, label: "One", shortcut: ""}, {id: 2u64, label: "Two"}])"#,
            ),
        ] {
            let source = format!(
                r#"@fret(1)
import {{ {control}, AppTokens, {theme} }} from "@fret_ui/app"
export component Scene() {{
    state opened: Bool = true
    stack(size: 100%) @portal_host(space: .local, clip: .surface, modal: .local) {{
        col(size: 100%, pad: 16dp) @theme(apply: {theme}) {{
            frame(key: "accent", size: 1dp, bg: $AppTokens.surface.elevated)
            {body}
        }}
    }}
}}"#
            );
            let mut ui = SceneBuilder::new(&source, [640, 480]).mount();
            key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
            let accent = ui.tree.style(keyed(&ui, "accent")).unwrap().background;
            let mut highlighted = 0;
            for row in package_fixtures::parts(&ui, "option") {
                if !ui.tree.is_painted(row) {
                    continue;
                }
                let style = ui.tree.style(row).unwrap();
                assert_eq!(
                    ui.tree.resolved_corners(row).top_left,
                    if control == "CommandPalette" { 10. } else { 6. }
                );
                assert!(
                    !style
                        .decoration
                        .is_some_and(|d| d.shadows.iter().any(|s| s.inset()))
                );
                if !high {
                    assert_eq!(style.border_width, 0.);
                    assert!(
                        style
                            .border_width_overrides
                            .into_iter()
                            .flatten()
                            .all(|w| w == 0.)
                    );
                }
                if style.background == accent {
                    highlighted += 1;
                    if high {
                        assert!(style.border_width >= 1.);
                        assert!(craft_harness::contrast_over(style.border_color, accent) >= 3.);
                    }
                }
                if control == "CommandPalette" {
                    assert_eq!(required_bounds(&ui, row).height, 32.);
                }
            }
            assert_eq!(highlighted, 1, "{theme}/{control}");
            if control == "CommandPalette" {
                assert_eq!(package_fixtures::parts(&ui, "shortcut").count(), 0);
                assert_eq!(
                    required_bounds(&ui, keyed(&ui, "command_palette_panel")).width,
                    512.
                );
                let search = keyed(&ui, "command_palette_search");
                assert_eq!(
                    required_bounds(&ui, ui.tree.parent(search).unwrap()).height,
                    32.
                );
            }
        }
    }
}

#[test]
fn button_detent_is_immediate_and_releases_from_the_pressed_position() {
    use fret_core::{PointerButton, input::PointerPhase};
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { Button } from "@fret_ui/app"
export component Scene() { col(pad: 12dp) { Button(label: "Apply") } }"#,
        [220, 100],
    )
    .reduced_motion(false)
    .mount();
    let id = keyed(&ui, "button");
    let rest = required_bounds(&ui, id);
    let point = [rest.x + 10., rest.y + 10.];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(required_bounds(&ui, id).y, rest.y + 1.);
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(required_bounds(&ui, id).y, rest.y + 1.);
    ui.pump(Duration::from_millis(125)).unwrap();
    assert_eq!(required_bounds(&ui, id).y, rest.y);
    assert_parked(&mut ui);
}

#[test]
fn switch_tab_and_accordion_reverse_from_the_current_sample() {
    const SOURCE: &str = r#"@fret(1)
import { Switch, Tabs, Accordion, PALETTE } from "@fret_ui/app"
extern readonly active: Bool
export component Scene() {
    col(w: 100%, gap: 12dp, pad: 16dp) @theme(apply: PALETTE) {
        Switch(checked: active)
        Tabs(selected: active ? 2u64 : 1u64, items: [{id: 1u64,label: "Files"},{id: 2u64,label: "History"}])
        Accordion::<RowKey>(expanded: active ? 1u64 : null, items: [{id: 1u64,label: "More",content: "Details"}])
    }
}"#;
    let positions = |ui: &FretTester| {
        let pill = ui
            .tree
            .node_ids()
            .find(|&n| ui.tree.key(n) == Some("tab_selection") && ui.tree.is_painted(n));
        let tab = pill.unwrap_or_else(|| {
            package_fixtures::parts(ui, "tab")
                .find(|&n| ui.tree.pseudo_state(n).contains(PseudoState::SELECTED))
                .unwrap()
        });
        [
            required_bounds(ui, keyed(ui, "switch_thumb")).x,
            ui.tree.paint_bounds(tab).unwrap().x,
            ui.tree
                .transform(keyed(ui, "accordion_glyph"))
                .unwrap_or_default()
                .rotation
                .abs()
                .to_degrees(),
        ]
    };
    for (theme, reduced) in [("light", false), ("dark", true), ("high_contrast", false)] {
        let mut store = DataStore::new();
        let active = store.path("active");
        assert!(store.set(active, false.into()));
        let mut ui = SceneBuilder::new(&SOURCE.replace("PALETTE", theme), [420, 380])
            .store(store)
            .reduced_motion(reduced)
            .mount();
        ui.pump(Duration::from_millis(300)).unwrap();
        let before = positions(&ui);
        assert!(ui.store.set(active, true.into()));
        ui.pump(Duration::ZERO).unwrap();
        let first = positions(&ui);
        ui.pump(Duration::from_millis(40)).unwrap();
        let mid = positions(&ui);
        assert!(ui.store.set(active, false.into()));
        ui.pump(Duration::ZERO).unwrap();
        let reversed = positions(&ui);
        ui.pump(Duration::from_millis(550)).unwrap();
        assert_eq!(positions(&ui), before);
        assert!(ui.store.set(active, true.into()));
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(550)).unwrap();
        let end = positions(&ui);
        assert!(
            (end[0] - before[0] - 14.).abs() < 0.1,
            "{before:?} -> {end:?}"
        );
        for i in 0..3 {
            assert!(end[i] > before[i], "{theme}: {before:?} -> {end:?}");
            if reduced || theme == "high_contrast" {
                assert_eq!(first[i], end[i], "{theme} channel {i}");
                assert_eq!(reversed[i], before[i]);
            } else {
                assert!(
                    mid[i] > before[i] && mid[i] < end[i],
                    "{before:?} -> {mid:?} -> {end:?}"
                );
                assert!(
                    (reversed[i] - mid[i]).abs() < 0.75,
                    "{mid:?} -> {reversed:?}"
                );
            }
        }
        assert_parked(&mut ui);
    }
}

#[test]
fn popup_and_modal_have_shorter_exits_and_park_at_both_endpoints() {
    use fret_core::WakeDemand;
    for (control, enter, exit) in [("Popover", 150, 100), ("Dialog", 200, 120)] {
        for (theme, reduced) in [("light", false), ("dark", true), ("high_contrast", false)] {
            let source = format!(
                r#"@fret(1)
import {{ {control}, {theme} }} from "@fret_ui/app"
extern readonly open: Bool
export component Scene() {{
    stack(size: 100%) @portal_host(space: .local, clip: .surface, modal: .local) {{
        col(size: 100%, pad: 16dp) @theme(apply: {theme}) {{ {control}(open: open, title: "Settings") }}
    }}
}}"#
            );
            let mut store = DataStore::new();
            let open = store.path("open");
            assert!(store.set(open, false.into()));
            let mut ui = SceneBuilder::new(&source, [640, 440])
                .store(store)
                .reduced_motion(reduced)
                .mount();
            assert!(ui.store.set(open, true.into()));
            ui.pump(Duration::ZERO).unwrap();
            let panel = if control == "Popover" {
                package_fixtures::parts(&ui, "content")
                    .find(|&node| ui.tree.is_painted(node))
                    .unwrap()
            } else {
                keyed(&ui, "dialog_panel")
            };
            let sample = |ui: &FretTester| {
                let rect = required_bounds(ui, panel);
                let opacity = fret_test::ux_oracles::effective_node_opacity(&ui.tree, panel);
                assert!(opacity >= 0.99, "{control}/{theme}: {opacity}");
                let image = CpuGoldenRenderer::default()
                    .capture(ui)
                    .unwrap()
                    .into_image();
                let pixel = image
                    .pixel(
                        (rect.x + rect.width / 2.) as u32,
                        (rect.y + rect.height - 12.) as u32,
                    )
                    .unwrap();
                (rect, pixel)
            };
            let first = sample(&ui);
            let mid_frame = ui.pump(Duration::from_millis(enter / 2)).unwrap();
            let mid = sample(&ui);
            ui.pump(Duration::from_millis(enter / 2 + 1)).unwrap();
            assert_parked(&mut ui);
            ui.pump(Duration::ZERO).unwrap();
            let steady = sample(&ui);
            assert_eq!(first.1, steady.1, "{control}/{theme}");
            assert_eq!(mid.1, steady.1, "{control}/{theme}");
            if reduced || theme == "high_contrast" {
                assert_eq!(first, steady);
                assert_eq!(mid, steady);
            } else {
                assert_ne!(mid_frame.wake(), WakeDemand::Parked);
                assert!(
                    first.0.width < mid.0.width && mid.0.width < steady.0.width,
                    "{control}: {first:?} {mid:?} {steady:?}"
                );
            }
            assert!(ui.store.set(open, false.into()));
            ui.pump(Duration::ZERO).unwrap();
            if !reduced && theme != "high_contrast" {
                let frame = ui.pump(Duration::from_millis(exit / 2)).unwrap();
                assert_ne!(frame.wake(), WakeDemand::Parked);
                let opacity = fret_test::ux_oracles::effective_node_opacity(&ui.tree, panel);
                assert!(
                    opacity > 0. && opacity < 0.99,
                    "{control} exiting: {opacity}"
                );
                let exiting = required_bounds(&ui, panel);
                assert!(ui.store.set(open, true.into()));
                ui.pump(Duration::ZERO).unwrap();
                let resumed = fret_test::ux_oracles::effective_node_opacity(&ui.tree, panel);
                assert!(
                    (resumed - opacity).abs() < 0.04,
                    "{control}: {opacity} -> {resumed}"
                );
                assert!((required_bounds(&ui, panel).width - exiting.width).abs() < 1.);
                ui.pump(Duration::from_millis(enter + 1)).unwrap();
                // Reversing a modal also reverses the independent scrim track.
                ui.settle(Duration::from_millis(16), 20).unwrap();
                assert_parked(&mut ui);
                ui.pump(Duration::ZERO).unwrap();
                assert_eq!(sample(&ui), steady);
                assert!(ui.store.set(open, false.into()));
                ui.pump(Duration::ZERO).unwrap();
                ui.pump(Duration::from_millis(exit + 1)).unwrap();
            }
            assert_parked(&mut ui);
            assert!(!ui.tree.is_painted(panel));
        }
    }
}

#[test]
fn checked_switch_and_gallery_autosave_paint_selection_on_frame_zero() {
    for theme in ["dark", "light"] {
        for body in [
            "Switch(checked: true)",
            "Gallery(hosted_collections: true, w: 100%, h: 100%)",
        ] {
            let source = format!(
                r#"@fret(1)
import {{ AppTokens, Switch, {theme} }} from "@fret_ui/app"
import {{ Gallery }} from "@fret_ui/app/gallery"
export component Scene() {{
    stack(w: 1440px, h: 860px, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
        {body}
        frame(key: "reference", size: 1dp, bg: $AppTokens.accent.selection)
    }}
}}"#
            );
            let ui = SceneBuilder::new(&source, [1440, 860])
                .reduced_motion(false)
                .mount_first_frame();
            let trigger = keyed(&ui, "switch");
            assert!(ui.tree.pseudo_state(trigger).contains(PseudoState::CHECKED));
            let track = keyed(&ui, "switch_track");
            let expected = ui.tree.style(keyed(&ui, "reference")).unwrap().background;
            assert_eq!(
                ui.tree.style(track).unwrap().background,
                expected,
                "{theme} {body}"
            );
            let thumb = keyed(&ui, "switch_thumb");
            assert_ne!(ui.tree.style(thumb).unwrap().background, expected);
            // Sample the exposed half, away from rounded edges and the thumb shadow.
            let image = CpuGoldenRenderer::default()
                .capture(&ui)
                .unwrap()
                .into_image();
            let pixel = |id| {
                let r = ui.tree.visual_bounds(id).unwrap();
                image
                    .pixel((r.x + 8.) as u32, (r.y + r.height / 2.) as u32)
                    .unwrap()
            };
            assert!(
                pixel(track)[3] > 0,
                "{theme} {body} {:?} {:?}",
                ui.tree.visual_bounds(track),
                ui.tree.visual_bounds(thumb)
            );
            assert_contrast(pixel(track), pixel(thumb));
            assert!(
                ui.tree.visual_bounds(thumb).unwrap().x
                    > ui.tree.visual_bounds(track).unwrap().x + 10.
            );
        }
    }
}

#[test]
fn choice_and_disclosure_labels_stay_clear_through_pointer_feedback() {
    use fret_core::{PointerButton, input::PointerPhase};
    for theme in ["dark", "light"] {
        let source = r#"@fret(1)
import { Accordion, Collapsible, Switch, Checkbox, RadioGroup, PALETTE } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, gap: 8dp) @theme(apply: PALETTE) {
        Switch(label: "Sync")
        Checkbox(label: "Grid")
        RadioGroup(items: [{id: 1u64, label: "Fine"}])
        Accordion::<RowKey>(expanded: null, items: [{id: 1u64, label: "Options"}])
        Collapsible(label: "More", open: false)
    }
}"#
        .replace("PALETTE", theme);
        let mut ui = SceneBuilder::new(&source, [480, 480]).mount();
        for key in [
            "switch",
            "checkbox",
            "radio_option",
            "accordion_toggle",
            "collapsible_toggle",
        ] {
            let node = keyed(&ui, key);
            let r = required_bounds(&ui, node);
            let center = [r.x + r.width / 2., r.y + r.height / 2.];
            for (phase, state) in [
                (PointerPhase::Move([0.; 2]), PseudoState::HOVERED),
                (
                    PointerPhase::Down(PointerButton::Primary),
                    PseudoState::ACTIVE,
                ),
            ] {
                ui.dispatch(phase.at(PointerId::Mouse, center));
                ui.pump(Duration::from_millis(250)).unwrap();
                assert!(
                    ui.tree.pseudo_state(node).contains(state),
                    "{theme} {key} {state:?}"
                );
                assert_eq!(
                    ui.tree.style(node).unwrap().background.a,
                    0.,
                    "{theme} {key} {state:?}"
                );
            }
            ui.dispatch(InputEvent::PointerCancel {
                id: PointerId::Mouse,
            });
            ui.pump(Duration::ZERO).unwrap();
        }
    }
}

#[test]
fn table_text_origins_selection_and_resize_feedback_match_the_theme() {
    for theme in ["dark", "light"] {
        let source = r#"@fret(1)
import { AppTokens, DataTable, PALETTE } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, gap: 12dp) @theme(apply: PALETTE) {
        DataTable(show_header: false,
            columns: [{ id: 1u64, label: "Export" }, { id: 2u64, label: "State" }],
            rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Photo" }, { id: 2u64, label: "Ready" }] }],
            selected: 1u64,
        )
        DataTable(show_header: false, columns: [{ id: 1u64, label: "Resizable" }])
        frame(key: "selected_fill", size: 1dp, bg: $AppTokens.accent.selection_subtle)
        frame(key: "rest_handle_fill", size: 1dp, bg: mix_color($AppTokens.border.default, $AppTokens.border.strong, 0.25))
        frame(key: "handle_fill", size: 1dp, bg: $AppTokens.border.strong)
    }
}"#.replace("PALETTE", theme);
        let mut ui = SceneBuilder::new(&source, [480, 420]).mount();
        for (heading, value) in [("Export", "Photo"), ("State", "Ready")] {
            let header = required_text(&ui, heading);
            let cell = required_text(&ui, value);
            let x = |node| ui.tree.content_bounds(node).unwrap().x;
            assert!(
                (x(header) - x(cell)).abs() <= 0.5,
                "{theme} {heading} {} vs {}",
                x(header),
                x(cell)
            );
            assert!((x(cell) - ui.tree.bounds(cell).unwrap().x - 12.).abs() <= 0.5);
            let row = ui.tree.parent(cell).unwrap();
            assert!(ui.tree.pseudo_state(row).contains(PseudoState::SELECTED));
            assert_eq!(
                ui.tree.style(row).unwrap().background,
                ui.tree
                    .style(keyed(&ui, "selected_fill"))
                    .unwrap()
                    .background
            );
            for node in [row, cell] {
                assert!(
                    !ui.tree
                        .style(node)
                        .unwrap()
                        .decoration
                        .is_some_and(|d| d.shadows.iter().any(|s| s.inset())),
                    "{theme} {heading} selection inset"
                );
            }
        }
        let divider = keyed(&ui, "data_table_resize");
        let mark = keyed(&ui, "data_table_resize_indicator");
        assert_eq!(
            ui.tree.style(mark).unwrap().background,
            ui.tree
                .style(keyed(&ui, "rest_handle_fill"))
                .unwrap()
                .background
        );
        let rest_pill = required_bounds(&ui, mark);
        assert!(
            rest_pill.width > 0. && rest_pill.width <= 1.5 && (rest_pill.height - 16.).abs() < 0.5
        );
        ui.hover(&Finder::Id(divider), true).unwrap();
        ui.pump(Duration::from_millis(250)).unwrap();
        assert!(ui.tree.pseudo_state(divider).contains(PseudoState::HOVERED));
        assert!(required_bounds(&ui, divider).width >= 10.);
        let pill = required_bounds(&ui, mark);
        assert!(pill.width >= 1.5 && pill.width <= 2.5 && (pill.height - 20.).abs() < 0.5);
        assert_eq!(ui.tree.style(divider).unwrap().background.a, 0.);
        assert_eq!(
            ui.tree.style(mark).unwrap().background,
            ui.tree.style(keyed(&ui, "handle_fill")).unwrap().background
        );
    }
}

#[test]
fn dark_toggle_and_joined_outline_buttons_have_distinct_surfaces_and_one_seam() {
    let ui = SceneBuilder::new(
        r#"@fret(1)
import { AppTokens, Button, ButtonGroup, Toggle, dark } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, gap: 12dp, bg: $AppTokens.surface.raised) @theme(apply: dark) {
        ButtonGroup() {
            Button(label: "Copy", variant: .Outline)
            Button(label: "Paste", variant: .Outline)
        }
        Toggle(label: "Off", key: "off")
        Toggle(label: "On", key: "on", checked: true)
        frame(key: "elevated", size: 1dp, bg: $AppTokens.surface.elevated)
    }
}"#,
        [400, 240],
    )
    .reduced_motion(false)
    .mount_first_frame();
    let fill = |key| ui.tree.style(keyed(&ui, key)).unwrap().background;
    assert_eq!(fill("off").a, 0.);
    assert_eq!(fill("on"), fill("elevated"));
    let [left, right] = ["Copy", "Paste"].map(|label| {
        let id = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        );
        let style = ui.tree.style(id).unwrap();
        assert_eq!(style.border_width, 1.);
        assert!(craft_harness::contrast_over(style.border_color, style.background) >= 1.2);
        (id, required_bounds(&ui, id))
    });
    assert!(
        (left.1.x + left.1.width - right.1.x).abs() <= 0.5,
        "{:?} {:?}",
        left.1,
        right.1
    );
    assert_eq!(
        ui.tree.inspect_paint_border_widths(right.0).unwrap().0[0],
        0.,
        "second joined button collapses its shared leading seam via @item_group"
    );
}

#[test]
fn stepper_switches_badge_and_number_together_on_every_frame() {
    for theme in ["light", "dark", "high_contrast"] {
        let source = r#"@fret(1)
import { Stepper, PALETTE } from "@fret_ui/app"
extern current: RowKey = "current"
export component Scene() {
    col(w: 100%) @theme(apply: PALETTE) {
        Stepper(steps: [{id: 1u64, label: "First"}, {id: 2u64, label: "Next"}], current: current)
    }
}"#
        .replace("PALETTE", theme);
        let mut store = DataStore::new();
        let current = store.path("current");
        assert!(store.set(current, 1u64.into()));
        let mut ui = SceneBuilder::new(&source, [400, 100])
            .store(store)
            .reduced_motion(false)
            .mount();
        let numbers = ["1", "2"].map(|label| required_text(&ui, label));
        let badge = |ui: &FretTester, number| {
            ui.tree
                .style(ui.tree.parent(number).unwrap())
                .unwrap()
                .background
        };
        let active = badge(&ui, numbers[0]);
        assert_ne!(active, badge(&ui, numbers[1]));
        for next in [2u64, 1] {
            assert!(ui.store.set(current, next.into()));
            for frame in 0..=8 {
                ui.pump(Duration::from_millis(if frame == 0 { 0 } else { 16 }))
                    .unwrap();
                for (index, number) in numbers.into_iter().enumerate() {
                    let bg = badge(&ui, number);
                    let ink = ui.tree.style(number).unwrap().text_color;
                    assert_eq!(
                        bg == active,
                        index as u64 + 1 == next,
                        "{theme} frame {frame}"
                    );
                    assert!(
                        craft_harness::contrast_over(ink, bg) >= 4.5,
                        "{theme} frame {frame} {ink:?} on {bg:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn disabled_current_step_keeps_high_contrast_badge_ink() {
    let ui = SceneBuilder::new(
        r#"@fret(1)
import { AppTokens, Stepper, high_contrast } from "@fret_ui/app"
export component Scene() {
    col(w: 100%) @theme(apply: high_contrast) {
        Stepper(steps: [{id: 1u64, label: "Locked", disabled: true}], current: 1u64)
        frame(key: "disabled", size: 1dp, bg: $AppTokens.text.disabled)
        frame(key: "ink", size: 1dp, bg: $AppTokens.text.on_accent)
    }
}"#,
        [300, 100],
    )
    .mount();
    let number = required_text(&ui, "1");
    let ink = ui.tree.style(number).unwrap().text_color;
    let bg = ui
        .tree
        .style(ui.tree.parent(number).unwrap())
        .unwrap()
        .background;
    assert_eq!(ink, ui.tree.style(keyed(&ui, "ink")).unwrap().background);
    assert!(craft_harness::contrast_over(ink, bg) >= 7.);
    assert_eq!(
        ui.tree
            .style(required_text(&ui, "Locked"))
            .unwrap()
            .text_color,
        ui.tree.style(keyed(&ui, "disabled")).unwrap().background
    );
}

#[test]
fn dark_toggle_group_distinguishes_selection_from_adjacent_hover() {
    for spaced in [false, true] {
        let source = r#"@fret(1)
import { ToggleGroup, dark } from "@fret_ui/app"
export component Scene() {
    col(w: 100%) @theme(apply: dark) {
        ToggleGroup(spaced: SPACED, selected: 1u64, items: [{id: 1u64, label: "Left"}, {id: 2u64, label: "Right"}])
    }
}"#.replace("SPACED", &spaced.to_string());
        let mut ui = SceneBuilder::new(&source, [300, 100]).mount();
        let [left, right] =
            ["Left", "Right"].map(|label| ui.tree.parent(required_text(&ui, label)).unwrap());
        ui.hover(&Finder::Id(right), true).unwrap();
        ui.pump(Duration::from_millis(250)).unwrap();
        assert!(ui.tree.pseudo_state(left).contains(PseudoState::CHECKED));
        assert!(ui.tree.pseudo_state(right).contains(PseudoState::HOVERED));
        let [selected, hovered] = [left, right].map(|id| ui.tree.style(id).unwrap().background);
        assert_eq!([selected.a, hovered.a], [1., 1.]);
        assert_ne!(selected, hovered, "spaced={spaced}");
    }
}
