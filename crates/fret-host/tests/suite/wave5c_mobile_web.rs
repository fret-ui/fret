use fret_base::{BaseRuntime, UiSurfaceRuntime};
use fret_core::{
    ClipboardIntent, FocusMode, FrameClockSample, KeyCode, KeyStroke, NodeId, NodeKind, NodeStyle,
    SurfaceMapping, UiTree,
    behaviors::NavTarget,
    input::ShortcutPlatform,
    layout::{Length, ViewportMetrics},
    paint::PaintCache,
    semantics::{ControlSemantics, SemanticsActions, SemanticsFlags, SemanticsNode, SemanticsRole},
    text::{EnterKeyHint, ImePurpose, InputMode, TextEditConfig, TextLayoutCache, Utf16Range},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, ValueKey,
    frame::{SurfaceFrame, SurfaceFrameInput},
    parse_blueprint,
    patch::VirtualItemKey,
};
use fret_host::{
    browser::{
        AriaId, AriaProjection, BrowserCoordinates, BrowserInput, BrowserInputPhase,
        BrowserKeyDown, BrowserTextEdit, ClipboardEventData, ImeProxySnapshot,
        dispatch_activated_clipboard, dispatch_activated_clipboard_for_seat, drain_cues,
        native_clipboard, native_clipboard_for_seat, native_clipboard_with_controls,
    },
    driver_core::mobile_frame,
};
use fret_render::{DrawList, Rect};
use unicode_segmentation::UnicodeSegmentation;

use super::common::test_text;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn verify_mobile_browser_contracts() {
    animated_keyboard_and_rotation_reflow_and_reveal_an_active_preedit();
    proxy_uses_synchronous_hit_testing_and_css_geometry_at_high_dpi();
    safari_trailing_enter_and_dom_text_delivery_are_single_owner();
    native_clipboard_and_activation_dispatch_preserve_editor_revision();
    password_editor_does_not_mirror_or_copy_its_draft();
    aria_is_lazy_merges_textfield_and_keys_recycled_rows_by_business_identity();
    native_and_browser_share_live_layer_exposure_and_focus_actions();
    native_and_browser_share_virtual_viewport_membership();
    proxy_follows_forward_focus_and_sets_purpose_attributes();
    native_clipboard_with_controls_filters_pin_and_drains_cues();
    browser_file_hover_and_drop_validate_the_live_offer();
    browser_file_handles_are_bounded_and_never_reused();
    browser_gamepads_emit_only_seat_local_deltas_and_neutral_resets();
    browser_gamepad_standard_buttons_and_slot_replacement();
    browser_eyedropper_rejects_malformed_colors_and_stale_promises();
    browser_seats_isolate_editor_sessions_keyboard_and_assistive_focus();
    browser_clipboard_seats_never_cross_editors();
    browser_gamepad_replacement_orders_retirement_before_reconnect();
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    browser_gamepad_navigator_idle_poll_allocates_nothing();
    browser_aria_rejects_stale_projection_callbacks();
    secondary_aria_focus_escapes_primary_focus_trap();
}

#[test]
fn animated_keyboard_and_rotation_reflow_and_reveal_an_active_preedit() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mut text = test_text();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::new();
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"
@fret(1)
export component Tablet() {
    state draft: String = "Draft"

    scroll_view(w: 100vw, h: 100vh) {
        frame(h: 250dp)
        text_input(w: .fill, h: 36dp, value <=> draft, input_mode: .search, enter_key_hint: .search)
        frame(h: $env.keyboard_inset_bottom)
    }
}
"#,
            )
            .unwrap(),
            "Tablet",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let scroller = tree.children(root)[0];
    let editor = tree.children(scroller)[1];
    let mut update = |tree: &mut UiTree,
                      store: &mut DataStore,
                      text: &mut TextLayoutCache,
                      epoch,
                      size: [f32; 2],
                      inset| {
        let mapping = mapping(size, 2.0);
        let mut env = SurfaceEnvironment::for_mapping(mapping);
        env.keyboard_inset_bottom = inset;
        env.pointer_coarse = true;
        let input =
            SurfaceFrameInput::new(root, env.viewport, 2.0, 0.0).with_clock(FrameClockSample {
                frame_epoch: epoch,
                dt_seconds: 0.016,
                monotonic_ns: epoch * 16_000_000,
            });
        let runtime = UiSurfaceRuntime::new(
            SurfaceFrame {
                tree,
                store,
                text,
                paint_cache: &mut paint_cache,
                draw_list: &mut draw_list,
            },
            &mut controls,
        );
        assert!(
            mobile_frame(runtime, input, mapping, env, |runtime| runtime
                .flush([&mut mount]))
            .unwrap()
            .repainted
        );
        assert_eq!(
            tree.surface_mapping(root).unwrap().logical_size(),
            [size[0], size[1] - inset]
        );
        assert_eq!(tree.bounds(editor).unwrap().width, size[0]);
        let keyboard = store
            .surface_environment_path(tree.id(), root, "$env.keyboard-inset-bottom")
            .unwrap();
        assert_eq!(
            store.public_value(keyboard),
            Some(&UiValue::Length(Length::Px(inset)))
        );
    };
    update(&mut tree, &mut store, &mut text, 1, [320.0, 480.0], 0.0);
    assert!(tree.set_focus_in(root, editor));
    let mut browser = BrowserInput::default();
    browser
        .ime
        .synchronize(&tree, root, &mut text, Default::default())
        .unwrap();
    assert!(browser.ime.composition_start(&mut tree, root));
    assert!(
        browser
            .ime
            .composition_update(&mut tree, root, "かな😊", Some(Utf16Range::new(2, 4)))
    );
    let occupant = tree.occupant_id(editor);
    let marked = tree.marked_range_utf16(editor).unwrap();
    let draft = tree.text_edit(editor).unwrap().draft().to_owned();
    let revision = tree.text_edit(editor).unwrap().doc_revision();
    for (index, (size, inset)) in [
        ([320.0, 480.0], 30.0),
        ([320.0, 480.0], 230.0),
        ([480.0, 320.0], 160.0),
        ([480.0, 320.0], 80.0),
        ([480.0, 320.0], 0.0),
    ]
    .into_iter()
    .enumerate()
    {
        update(
            &mut tree,
            &mut store,
            &mut text,
            index as u64 + 2,
            size,
            inset,
        );
        assert_eq!(tree.occupant_id(editor), occupant);
        assert_eq!(tree.focused(), Some(editor));
        assert_eq!(tree.marked_range_utf16(editor), Some(marked));
        let edit = tree.text_edit(editor).unwrap();
        assert_eq!(edit.draft(), draft);
        assert_eq!(edit.doc_revision(), revision);
        let caret = browser
            .ime
            .synchronize(&tree, root, &mut text, Default::default())
            .unwrap();
        assert_eq!(caret.input_mode, "search");
        assert_eq!(caret.enter_key_hint, Some("search"));
        assert!(caret.surrounding.is_none());
        let bounds = tree.visual_bounds(editor).unwrap();
        assert!(
            bounds.y >= 0.0 && bounds.y + bounds.height <= size[1] - inset,
            "{bounds:?}"
        );
        assert!(
            caret.caret_css.y >= 0.0
                && caret.caret_css.y + caret.caret_css.height <= size[1] - inset
        );
        if inset >= 160.0 {
            assert!(tree.scroll_offset(scroller)[1] > 0.0);
        }
    }
    assert!(
        browser
            .ime
            .composition_end(&mut tree, root, "仮名😊", 120_000_000)
    );
    assert!(tree.text_edit(editor).unwrap().draft().contains("仮名😊"));
    assert!(tree.marked_range_utf16(editor).is_none());
}

#[test]
fn proxy_uses_synchronous_hit_testing_and_css_geometry_at_high_dpi() {
    let value = "👩‍🔬e\u{301}".repeat(48);
    let (mut tree, root, editor, mut text) = editor_fixture(
        &value,
        TextEditConfig::default().with(|config| {
            config.input_mode = Some(InputMode::Decimal);
            config.enter_key_hint = Some(EnterKeyHint::Done);
        }),
    );
    let mut browser = BrowserInput::default();
    let mut focus = None;
    assert!(
        !browser
            .ime
            .focus_on_pointer_down(&tree, root, [250.0, 60.0], |_| panic!(
                "canvas hit received keyboard focus"
            ))
    );
    assert!(
        browser
            .ime
            .focus_on_pointer_down(&tree, root, [6.0, 6.0], |target| focus = Some(target))
    );
    assert_eq!(focus, tree.occupant_id(editor));
    let caret = "👩‍🔬e\u{301}".encode_utf16().count() * 24;
    assert!(tree.set_text_selection_utf16(editor, [caret + 5, caret]));
    let coordinates = BrowserCoordinates {
        canvas_origin: [20.0, 34.0],
        visual_viewport_offset: [3.0, 10.0],
    };
    let snapshot = browser
        .ime
        .synchronize(&tree, root, &mut text, coordinates)
        .unwrap();
    assert_eq!(
        snapshot.caret_css,
        tree.ime_query(root, &mut text)
            .unwrap()
            .cursor_area
            .translated([17.0, 24.0])
    );
    assert_eq!(ImeProxySnapshot::FONT_SIZE_PX, 16);
    assert_eq!(snapshot.input_mode, "decimal");
    assert_eq!(snapshot.enter_key_hint, Some("done"));
    assert_eq!(snapshot.purpose(), ImePurpose::Normal);
    assert_eq!(snapshot.autocomplete(), None);
    assert_eq!(snapshot.autocorrect(), None);
    assert_eq!(snapshot.autocapitalize(), None);
    assert_eq!(snapshot.spellcheck(), None);
    let mirror = snapshot.surrounding.unwrap();
    assert_eq!(mirror.text.graphemes(true).count(), 64);
    assert!(mirror.selection_backward);
    assert_eq!(
        mirror.document_start_utf16 + mirror.selection_utf16.start,
        caret
    );
    assert_eq!(mirror.selection_utf16.end - mirror.selection_utf16.start, 5);
}

#[test]
fn safari_trailing_enter_and_dom_text_delivery_are_single_owner() {
    let (mut tree, root, editor, mut text) = editor_fixture("", TextEditConfig::default());
    let mut browser = BrowserInput::default();
    browser
        .ime
        .synchronize(&tree, root, &mut text, Default::default())
        .unwrap();
    let key = |key| KeyStroke::logical(key, Default::default());
    let shortcuts = ShortcutPlatform::MacOs;
    for printable in [
        KeyCode::Character("e".into()),
        KeyCode::Space,
        KeyCode::Numpad1,
    ] {
        assert_eq!(
            browser.key_down(key(printable), false, false, 0, shortcuts),
            BrowserKeyDown::BrowserDefault
        );
    }
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "");
    for (phase, consumed) in [
        (BrowserInputPhase::BeforeInput { cancelable: false }, false),
        (BrowserInputPhase::Input, true),
    ] {
        assert_eq!(
            browser
                .ime
                .text_input(
                    &mut tree,
                    root,
                    phase,
                    BrowserTextEdit::Insert("e\u{301}"),
                    0
                )
                .consumed,
            consumed
        );
    }
    assert!(browser.ime.composition_start(&mut tree, root));
    assert!(browser.ime.composition_update(&mut tree, root, "に", None));
    assert_eq!(
        browser.key_down(key(KeyCode::Enter), false, true, 1, shortcuts),
        BrowserKeyDown::BrowserDefault
    );
    assert!(browser.ime.composition_end(&mut tree, root, "日本", 2));
    assert!(
        !browser
            .ime
            .text_input(
                &mut tree,
                root,
                BrowserInputPhase::Input,
                BrowserTextEdit::Composition,
                2
            )
            .consumed
    );
    assert_eq!(
        browser.key_down(key(KeyCode::Enter), false, false, 3, shortcuts),
        BrowserKeyDown::PreventDefault
    );
    assert_eq!(
        browser.key_down(key(KeyCode::Enter), true, false, 4, shortcuts),
        BrowserKeyDown::PreventDefault
    );
    assert!(browser.ime.swallow_key_up(&KeyCode::Enter));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "e\u{301}日本");
    assert!(matches!(
        browser.key_down(key(KeyCode::Enter), false, false, 5, shortcuts),
        BrowserKeyDown::Dispatch(_)
    ));

    assert!(browser.ime.composition_start(&mut tree, root));
    assert!(browser.ime.composition_update(&mut tree, root, "古", None));
    tree.set_text_authoritative(editor, "external").unwrap();
    assert!(!browser.ime.composition_end(&mut tree, root, "stale", 6));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "external");
}

#[derive(Default)]
struct Clipboard {
    text: Option<String>,
    allow_write: bool,
}

impl ClipboardEventData for Clipboard {
    fn read_text(&mut self) -> Option<String> {
        self.text.clone()
    }
    fn write_text(&mut self, text: &str) -> bool {
        if self.allow_write {
            self.text = Some(text.into());
        }
        self.allow_write
    }
}

#[test]
fn native_clipboard_and_activation_dispatch_preserve_editor_revision() {
    let (mut tree, root, editor, _) = editor_fixture("hello world", TextEditConfig::default());
    let mut browser = BrowserInput::default();
    let key = KeyStroke::logical(
        KeyCode::Character("c".into()),
        ShortcutPlatform::MacOs.primary_modifiers(),
    );
    assert_eq!(
        browser.key_down(key, false, false, 0, ShortcutPlatform::MacOs),
        BrowserKeyDown::BrowserDefault
    );
    assert!(tree.set_text_selection_utf16(editor, [0, 5]));
    let mut clipboard = Clipboard::default();
    assert!(!native_clipboard(
        &mut tree,
        root,
        ClipboardIntent::Cut,
        &mut clipboard
    ));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "hello world");
    clipboard.allow_write = true;
    assert!(native_clipboard(
        &mut tree,
        root,
        ClipboardIntent::Copy,
        &mut clipboard
    ));
    assert_eq!(clipboard.text.as_deref(), Some("hello"));
    assert!(native_clipboard(
        &mut tree,
        root,
        ClipboardIntent::Cut,
        &mut clipboard
    ));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), " world");
    assert!(native_clipboard(
        &mut tree,
        root,
        ClipboardIntent::Paste,
        &mut clipboard
    ));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "hello world");

    let dispatch = |tree: &mut UiTree| tree.request_clipboard(root, ClipboardIntent::Paste);
    let stale =
        dispatch_activated_clipboard(&mut tree, true, dispatch, |_, request| request).unwrap();
    assert!(tree.set_text_selection_utf16(editor, [0, 1]));
    assert!(!tree.apply_clipboard_paste(stale, "stale"));
    assert!(
        dispatch_activated_clipboard::<()>(
            &mut tree,
            false,
            |_| panic!("dispatch without activation"),
            |_, _| panic!("clipboard without activation")
        )
        .is_none()
    );
    assert_eq!(
        dispatch_activated_clipboard(&mut tree, true, dispatch, |tree, request| tree
            .apply_clipboard_paste(request, "H")),
        Some(true)
    );
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "Hello world");
}

#[test]
fn browser_clipboard_seats_never_cross_editors() {
    use fret_core::SeatId;
    let (mut tree, root, first, mut text) = editor_fixture("A-primary", TextEditConfig::default());
    let second = tree
        .spawn_child(
            root,
            NodeKind::Text("B-secondary".into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.0);
                style.height = Length::Px(32.0);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_text_input(second, Some(TextEditConfig::default()));
    let seat = SeatId(7);
    assert!(tree.set_focus_for_seat(root, seat, second));
    let extent = [360.0, 100.0];
    SurfaceFrameInput::new(root, ViewportMetrics::new(extent), 1.0, 0.0)
        .with_mapping(mapping(extent, 1.0))
        .layout(&mut tree, &mut text);

    let mut clipboard = Clipboard {
        allow_write: true,
        ..Default::default()
    };
    assert!(tree.set_text_selection_utf16(first, [0, 1]));
    assert!(native_clipboard(
        &mut tree,
        root,
        ClipboardIntent::Copy,
        &mut clipboard,
    ));
    assert_eq!(clipboard.text.as_deref(), Some("A"));
    assert_eq!(tree.text_edit(first).unwrap().draft(), "A-primary");

    assert!(tree.set_text_selection_utf16(second, [0, 1]));
    assert!(native_clipboard_for_seat(
        &mut tree,
        root,
        seat,
        ClipboardIntent::Cut,
        &mut clipboard,
    ));
    assert_eq!(clipboard.text.as_deref(), Some("B"));
    assert_eq!(tree.text_edit(first).unwrap().draft(), "A-primary");
    assert_eq!(tree.text_edit(second).unwrap().draft(), "-secondary");

    assert!(native_clipboard_for_seat(
        &mut tree,
        root,
        seat,
        ClipboardIntent::Paste,
        &mut clipboard,
    ));
    assert_eq!(tree.text_edit(first).unwrap().draft(), "A-primary");
    assert_eq!(tree.text_edit(second).unwrap().draft(), "B-secondary");
    let activated = dispatch_activated_clipboard_for_seat(
        &mut tree,
        seat,
        true,
        |tree, seat| tree.request_clipboard_for_seat(root, seat, ClipboardIntent::Paste),
        |_, request| request,
    );
    assert!(activated.is_some());

    tree.retire_input_seat(seat);
    assert!(!native_clipboard_for_seat(
        &mut tree,
        root,
        seat,
        ClipboardIntent::Paste,
        &mut clipboard,
    ));
    assert_eq!(tree.text_edit(first).unwrap().draft(), "A-primary");
}

#[test]
fn password_editor_does_not_mirror_or_copy_its_draft() {
    let (mut tree, root, editor, mut text) = editor_fixture(
        "private",
        TextEditConfig::default().with(|config| config.ime_purpose = ImePurpose::Password),
    );
    let mut semantics = SemanticsNode::new(SemanticsRole::TextInput);
    semantics.flags.insert(SemanticsFlags::SECRET);
    tree.node_mut(editor)
        .unwrap()
        .set_semantics(Some(semantics))
        .unwrap();
    assert!(tree.text_edit(editor).unwrap().draft().is_empty());
    tree.set_text_authoritative_str(editor, "private").unwrap();
    let mut browser = BrowserInput::default();
    assert!(tree.set_text_selection_utf16(editor, [0, 7]));
    let proxy = browser
        .ime
        .synchronize(&tree, root, &mut text, Default::default())
        .unwrap();
    assert!(proxy.surrounding.unwrap().text.is_empty());
    let mut clipboard = Clipboard {
        text: Some("previous".into()),
        allow_write: true,
    };
    assert!(!native_clipboard(
        &mut tree,
        root,
        ClipboardIntent::Copy,
        &mut clipboard
    ));
    assert_eq!(clipboard.text.as_deref(), Some("previous"));
}

#[test]
fn aria_is_lazy_merges_textfield_and_keys_recycled_rows_by_business_identity() {
    let (mut tree, root, editor, _) = editor_fixture("", TextEditConfig::default());
    tree.set_control_semantics(
        editor,
        Some(ControlSemantics {
            role: SemanticsRole::TextInput,
            label: Some("Name".into()),
            ..Default::default()
        }),
    );
    let first = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let second = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let mut browser = BrowserInput::default();
    let proxy = tree.occupant_id(editor);
    let coordinates = BrowserCoordinates {
        canvas_origin: [5.0, 8.0],
        ..Default::default()
    };
    let asleep = browser.aria.project(&tree, root, coordinates, proxy, |_| {
        panic!("traversed before activation")
    });
    assert!(asleep.nodes.is_empty() && asleep.ime_proxy.is_none());
    let tab = KeyStroke::logical(KeyCode::Tab, Default::default());
    assert!(matches!(
        browser.key_down(tab, false, false, 0, ShortcutPlatform::Control),
        BrowserKeyDown::Dispatch(_)
    ));
    let key = |name: &'static str| VirtualItemKey::Row(ValueKey::Str(name.into()));
    let mut project = |tree: &UiTree, slot, item| {
        browser
            .aria
            .project(tree, root, coordinates, proxy, |candidate| {
                (candidate == slot).then(|| (root, key(item)))
            })
    };
    let before = project(&tree, first, "alpha");
    assert_eq!(before.focus, Some(AriaId::ImeProxy));
    assert_eq!(
        before
            .ime_proxy
            .as_ref()
            .unwrap()
            .semantics
            .label
            .as_deref(),
        Some("Name")
    );
    assert!(!before.nodes.iter().any(|node| node.target.node == editor));
    assert_eq!(before.nodes[0].css_transform(), "translate3d(5px, 8px, 0)");
    let first_target = tree.occupant_id(first).unwrap();
    let first_node = before
        .nodes
        .iter()
        .find(|node| node.target == first_target)
        .unwrap();
    let first_id = first_node.id.clone();
    tree.retire_occupant(first).unwrap();
    let moved = project(&tree, second, "alpha");
    assert_eq!(
        moved
            .nodes
            .iter()
            .find(|node| node.target.node == second)
            .unwrap()
            .id,
        first_id
    );
    let reused = project(&tree, first, "beta");
    assert_ne!(
        reused
            .nodes
            .iter()
            .find(|node| node.target.node == first)
            .unwrap()
            .id,
        first_id
    );
    let mut controls = BaseRuntime::default();
    let mut store = DataStore::new();
    assert!(!browser.aria.focus_from_dom(
        &mut tree,
        &mut store,
        &mut controls,
        root,
        first_node.action_target
    ));
    let focus_reconciliation = browser.aria.focus_reconciliation();
    assert!(!focus_reconciliation());
    assert_eq!(
        browser.aria.reconcile_focus(|| {
            assert!(focus_reconciliation());
            assert!(
                browser
                    .aria
                    .reconcile_focus(|| panic!("re-entered focus reconciliation"))
                    .is_none()
            );
            browser.aria.focus_from_dom(
                &mut tree,
                &mut store,
                &mut controls,
                root,
                before.ime_proxy.as_ref().unwrap().action_target,
            )
        }),
        Some(false)
    );
    assert!(!focus_reconciliation());
}

#[test]
fn native_and_browser_share_live_layer_exposure_and_focus_actions() {
    use fret_a11y::{Accessibility, ActionResult, GraftTarget, accesskit as native};
    use fret_core::{
        InputEvent, SeatId,
        behaviors::{Layer, LayerKind, PortalClip, PortalModal},
        semantics::SemanticsActions,
    };

    for automatic in [false, true] {
        let activation = if automatic { "automatic" } else { "manual" };
        let source = format!(
            r#"@fret(1)
export component Main() {{
    tabs(default_value: "first", activation: .{activation}) {{
        row @wire(headless::Tabs::Strip) as part strip {{
            text &first("First", item_key: "first") @wire(headless::Tabs::Tab) as part tab
            text &second("Second", item_key: "second") @wire(headless::Tabs::Tab) as part tab
        }}
        row(item_key: "first") @wire(headless::Tabs::Panel) as part panel
        row(item_key: "second") @wire(headless::Tabs::Panel) as part panel
    }}
}}
"#
        );
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut controls = BaseRuntime::default();
        let tabs = controls
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(&source).unwrap(),
                "Main",
                Default::default(),
            )
            .unwrap();
        let first = tabs.named_node("first").unwrap();
        let second = tabs.named_node("second").unwrap();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.append_child(modal, tabs.root()).unwrap();
        let semantic_child = |tree: &mut UiTree, parent, role, label: &str| {
            let id = tree
                .spawn_child(parent, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.node_mut(id)
                .unwrap()
                .set_semantics(Some(SemanticsNode::new(role).with(|sem| {
                    sem.label = Some(label.into());
                })))
                .unwrap();
            id
        };
        let background = semantic_child(&mut tree, root, SemanticsRole::Button, "Background");
        let anchor = semantic_child(&mut tree, modal, SemanticsRole::Button, "Options");
        let menu = semantic_child(&mut tree, modal, SemanticsRole::Menu, "Options menu");
        let item = semantic_child(&mut tree, menu, SemanticsRole::MenuItem, "Inspect");
        let exiting = semantic_child(&mut tree, modal, SemanticsRole::Group, "Exiting");
        let exiting_child =
            semantic_child(&mut tree, exiting, SemanticsRole::Button, "Exiting child");
        tree.node_mut(modal)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(SemanticsRole::Dialog)))
            .unwrap();
        let dialog =
            Layer::new(modal, LayerKind::Modal).with(|layer| layer.dismiss_on_blur = false);
        let popup = Layer::new(menu, LayerKind::Menu).with(|layer| {
            layer.anchor = Some(anchor);
            layer.dismiss_on_blur = false;
        });
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root, dialog,
        ))
        .unwrap();
        let host = tree
            .capture_portal_host(root, modal, PortalClip::Surface, PortalModal::Local)
            .unwrap();
        tree.open_presentation(
            fret_core::behaviors::OpenPresentation::portal_panel(
                host,
                popup,
                tree.capture_presentation_seat(SeatId::PRIMARY),
            )
            .with_source(fret_core::behaviors::PresentationSource::Anchor(anchor)),
        )
        .unwrap();
        tree.set_exit_transition(exiting, true);
        assert!(tree.start_exit(exiting));
        assert!(tree.is_exiting_snapshot(exiting_child));

        let mut text = test_text();
        SurfaceFrameInput::new(root, ViewportMetrics::new([480.0, 320.0]), 1.0, 0.0)
            .layout(&mut tree, &mut text);
        let coordinates = BrowserCoordinates::default();
        let mut browser = BrowserInput::default();
        browser.aria.activate();
        let project = |browser: &mut BrowserInput, tree: &UiTree| {
            browser
                .aria
                .project(tree, root, coordinates, None, |_| None)
        };
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let mut update = |bridge: &mut Accessibility, tree: &UiTree| {
            bridge.update(
                tree,
                root,
                &mut text,
                GraftTarget {
                    tree_id: native::TreeId::ROOT,
                    scale: 1.0,
                },
            )
        };
        let aria_node = |projection: &AriaProjection, node| {
            projection
                .nodes
                .iter()
                .position(|entry| entry.target.node == node)
        };
        let initial = project(&mut browser, &tree);
        let updates = update(&mut bridge, &tree);
        for (node, exposed) in [
            (modal, true),
            (anchor, true),
            (menu, true),
            (item, true),
            (first, true),
            (second, true),
            (background, false),
            (exiting, false),
            (exiting_child, false),
        ] {
            assert_eq!(
                aria_node(&initial, node).is_some(),
                exposed,
                "ARIA exposure for {node:?}"
            );
            assert_eq!(
                bridge.published_id(node).is_some(),
                exposed,
                "AccessKit exposure for {node:?}"
            );
        }
        let aria_modal = &initial.nodes[aria_node(&initial, modal).unwrap()];
        assert!(aria_modal.semantics.flags.contains(SemanticsFlags::MODAL));
        assert!(aria_modal.surface_modal);
        let native_modal = bridge.published_id(modal).unwrap();
        assert!(
            updates
                .iter()
                .flat_map(|update| &update.nodes)
                .any(|(id, node)| *id == native_modal && node.is_modal())
        );
        let aria_menu = &initial.nodes[aria_node(&initial, menu).unwrap()];
        assert_eq!(aria_menu.action_target.opening(), tree.opening_id(menu));
        assert_eq!(
            initial.nodes[aria_node(&initial, item).unwrap()]
                .parent
                .as_ref(),
            Some(&aria_menu.id)
        );

        assert!(tree.close_layer(menu));
        assert!(tree.set_focus_in(root, first));
        let published_second = &initial.nodes[aria_node(&initial, second).unwrap()];
        let old_target = published_second.action_target;
        let native_second = bridge.published_id(second).unwrap();
        let focus_request = |id| native::ActionRequest {
            action: native::Action::Focus,
            target_node: id,
            target_tree: native::TreeId::ROOT,
            data: None,
        };
        let native_focus = |bridge: &Accessibility,
                            tree: &mut UiTree,
                            store: &mut DataStore,
                            controls: &mut BaseRuntime,
                            id| {
            let ActionResult::Widget(request) = bridge.action(tree, focus_request(id)) else {
                panic!("expected a Tabs focus continuation");
            };
            assert_eq!(request.action, SemanticsActions::FOCUS);
            assert!(
                controls
                    .dispatch_semantic_detailed(tree, store, root, SeatId::PRIMARY, request)
                    .handled
            );
        };
        let selected =
            |tree: &UiTree, node| tree.semantic_flags(node).contains(SemanticsFlags::SELECTED);
        native_focus(&bridge, &mut tree, &mut store, &mut controls, native_second);
        assert_eq!(tree.focused(), Some(second));
        assert_eq!(selected(&tree, second), automatic);
        native_focus(
            &bridge,
            &mut tree,
            &mut store,
            &mut controls,
            bridge.published_id(first).unwrap(),
        );
        assert!(selected(&tree, first));

        let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
        assert_eq!(tree.focused(), Some(first));
        assert_eq!(project(&mut browser, &tree).focus, None);
        assert_eq!(
            update(&mut bridge, &tree).last().unwrap().focus,
            native::NodeId(0)
        );
        assert!(!browser.aria.focus_from_dom(
            &mut tree,
            &mut store,
            &mut controls,
            root,
            old_target
        ));
        assert_eq!(
            bridge.action(&mut tree, focus_request(native_second)),
            ActionResult::Ignored
        );
        assert_eq!(tree.focused(), Some(first));

        let _ = tree.dispatch(root, InputEvent::WindowFocus(true), Default::default());
        assert!(tree.close_layer(modal));
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root, dialog,
        ))
        .unwrap();
        assert!(tree.set_focus_in(root, first));
        let reopened = project(&mut browser, &tree);
        let current = &reopened.nodes[aria_node(&reopened, second).unwrap()];
        assert_eq!(old_target.occupant(), current.target);
        assert_ne!(old_target.opening(), current.action_target.opening());
        assert!(!browser.aria.focus_from_dom(
            &mut tree,
            &mut store,
            &mut controls,
            root,
            old_target
        ));
        assert_eq!(
            bridge.action(&mut tree, focus_request(native_second)),
            ActionResult::Ignored
        );
        assert_eq!(tree.focused(), Some(first));

        assert!(browser.aria.focus_from_dom(
            &mut tree,
            &mut store,
            &mut controls,
            root,
            current.action_target
        ));
        assert_eq!(tree.focused(), Some(second));
        assert_eq!(selected(&tree, second), automatic);
        assert_eq!(project(&mut browser, &tree).focus, Some(current.id.clone()));
        let latest = update(&mut bridge, &tree);
        let id = bridge.published_id(second).unwrap();
        assert_ne!(id, native_second);
        assert_eq!(latest.last().unwrap().focus, id);
    }
}

#[test]
fn native_and_browser_share_virtual_viewport_membership() {
    use fret_a11y::{
        Accessibility, ActionResult, GraftTarget, VirtualItem, VirtualViewport, accesskit as native,
    };

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let spawn = |tree: &mut UiTree, parent, role, label: &str| {
        let id = tree
            .spawn_child(
                parent,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.focus_mode = FocusMode::All;
                }),
            )
            .unwrap();
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(role).with(|sem| {
                sem.label = Some(label.into());
            })))
            .unwrap();
        id
    };
    let viewport = spawn(&mut tree, root, SemanticsRole::ListBox, "Collection");
    let fixed = spawn(&mut tree, viewport, SemanticsRole::Button, "Fixed control");
    let first = spawn(&mut tree, viewport, SemanticsRole::Option, "First row");
    let last_branch = spawn(&mut tree, viewport, SemanticsRole::Group, "Last group");
    let last = spawn(&mut tree, last_branch, SemanticsRole::Option, "Last row");
    let mut text = test_text();
    SurfaceFrameInput::new(root, ViewportMetrics::new([480.0, 320.0]), 1.0, 0.0)
        .layout(&mut tree, &mut text);
    let mut browser = BrowserInput::default();
    browser.aria.activate();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut controls = BaseRuntime::default();
    let mut store = DataStore::new();
    let fixed_nodes = [fixed];
    let window = |index| VirtualViewport {
        container: viewport,
        total_count: 60,
        visible: index..index + 1,
        fixed_nodes: &fixed_nodes,
        a11y_focused_item: None,
    };
    let item = |index: usize| {
        let node = match index {
            0 => first,
            59 => last,
            _ => return None,
        };
        Some(VirtualItem::new(index.to_string(), Some(node)))
    };
    let mut previous = None;
    for index in [0, 59] {
        browser
            .aria
            .set_virtual_viewport(&tree, window(index), item);
        bridge.set_virtual_viewport(&tree, window(index), item);
        if let Some((target, id)) = previous {
            assert!(!browser.aria.focus_from_dom(
                &mut tree,
                &mut store,
                &mut controls,
                root,
                target
            ));
            assert_eq!(
                bridge.action(
                    &mut tree,
                    native::ActionRequest {
                        action: native::Action::Focus,
                        target_node: id,
                        target_tree: native::TreeId::ROOT,
                        data: None,
                    }
                ),
                ActionResult::Ignored
            );
            assert_eq!(tree.focused(), None);
        }
        let projected =
            browser
                .aria
                .project(&tree, root, BrowserCoordinates::default(), None, |node| {
                    let index = if node == first {
                        0
                    } else if node == last {
                        59
                    } else {
                        return None;
                    };
                    Some((viewport, VirtualItemKey::Row(ValueKey::I64(index))))
                });
        let _ = bridge.update(
            &tree,
            root,
            &mut text,
            GraftTarget {
                tree_id: native::TreeId::ROOT,
                scale: 1.0,
            },
        );
        for (node, exposed) in [
            (fixed, true),
            (first, index == 0),
            (last_branch, index == 59),
            (last, index == 59),
        ] {
            assert_eq!(
                projected
                    .nodes
                    .iter()
                    .any(|entry| entry.target.node == node),
                exposed,
                "browser exposure for {node:?}"
            );
            assert_eq!(
                bridge.published_id(node).is_some(),
                exposed,
                "native exposure for {node:?}"
            );
        }
        let visible = if index == 0 { first } else { last };
        let row = projected
            .nodes
            .iter()
            .find(|row| row.target.node == visible)
            .unwrap();
        assert!(matches!(row.id, AriaId::VirtualItem { .. }));
        previous = Some((row.action_target, bridge.published_id(visible).unwrap()));
    }
    browser.aria.clear_virtual_viewport(viewport);
    let ordinary = browser
        .aria
        .project(&tree, root, BrowserCoordinates::default(), None, |_| None);
    assert!(
        ordinary
            .nodes
            .iter()
            .any(|entry| entry.target.node == first)
    );
    assert!(ordinary.nodes.iter().any(|entry| entry.target.node == last));
}

#[test]
fn proxy_follows_forward_focus_and_sets_purpose_attributes() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let wrapper = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(220.0);
                style.height = Length::Px(40.0);
                style.focus_mode = FocusMode::Click;
            }),
        )
        .unwrap();
    let icon = tree
        .spawn_child(
            wrapper,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(20.0);
                style.height = Length::Px(20.0);
            }),
        )
        .unwrap();
    let editor = tree
        .spawn_child(
            wrapper,
            NodeKind::Text("".into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(160.0);
                style.height = Length::Px(28.0);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    let sibling = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(60.0);
                style.height = Length::Px(40.0);
            }),
        )
        .unwrap();
    tree.set_text_input(
        editor,
        Some(TextEditConfig::default().with(|config| {
            config.ime_purpose = ImePurpose::Password;
        })),
    );
    tree.set_forward_focus(wrapper, Some(NavTarget::Node(editor)));
    assert!(tree.set_focus_in(root, wrapper));
    assert_eq!(tree.focused(), Some(editor));
    let mut text = test_text();
    let extent = [320.0, 120.0];
    SurfaceFrameInput::new(root, ViewportMetrics::new(extent), 1.0, 0.0)
        .with_mapping(mapping(extent, 1.0))
        .layout(&mut tree, &mut text);

    let mut browser = BrowserInput::default();
    let icon_bounds = tree.bounds(icon).unwrap();
    let mut focused = None;
    assert!(browser.ime.focus_on_pointer_down(
        &tree,
        root,
        [icon_bounds.x + 4.0, icon_bounds.y + 4.0],
        |target| focused = Some(target),
    ));
    assert_eq!(focused, tree.occupant_id(editor));

    let sibling_bounds = tree.bounds(sibling).unwrap();
    assert!(!browser.ime.focus_on_pointer_down(
        &tree,
        root,
        [sibling_bounds.x + 4.0, sibling_bounds.y + 4.0],
        |_| panic!("unrelated sibling received keyboard focus"),
    ));

    let snapshot = browser
        .ime
        .synchronize(&tree, root, &mut text, BrowserCoordinates::default())
        .unwrap();
    assert_eq!(snapshot.purpose(), ImePurpose::Password);
    assert_eq!(snapshot.autocomplete(), Some("off"));
    assert_eq!(snapshot.autocorrect(), Some("off"));
    assert_eq!(snapshot.autocapitalize(), Some("off"));
    assert_eq!(snapshot.spellcheck(), Some("false"));
}

#[test]
fn native_clipboard_with_controls_filters_pin_and_drains_cues() {
    let module = parse_blueprint(
        r#"
@fret(1)
extern code: String = "code"
export component Main() {
    pin_input &pin(length: 4, pattern: .numeric, value <=> code) {
        text_input &editor(w: 160px, h: 32px) @wire(headless::PinInput::Input) as part input
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let path = store.path("code");
    let _ = store.set(path, UiValue::from(""));
    let mut controls = BaseRuntime::default();
    let mounted = controls
        .mount(&mut tree, &mut store, module, "Main", Default::default())
        .unwrap();
    let root = mounted.root();
    let editor = tree.find_by_key(root, "editor").or_else(|| {
        mounted
            .live_nodes()
            .find(|&node| mounted.part(node) == Some("input"))
    });
    let editor = editor.unwrap();
    assert!(tree.set_focus_in(root, editor));
    let mut text = test_text();
    let extent = [240.0, 80.0];
    SurfaceFrameInput::new(root, ViewportMetrics::new(extent), 1.0, 0.0)
        .with_mapping(mapping(extent, 1.0))
        .layout(&mut tree, &mut text);
    let _ = tree.drain_actions().count();

    let mut clipboard = Clipboard {
        text: Some("a1-b2 3!4".into()),
        allow_write: true,
    };
    assert!(native_clipboard_with_controls(
        &mut controls,
        &mut tree,
        &mut store,
        root,
        ClipboardIntent::Paste,
        &mut clipboard,
    ));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "1234");
    let actions: Vec<_> = tree.drain_actions().collect();
    assert!(
        actions.iter().any(|action| match action {
            fret_core::UiAction::SetPath {
                mode: fret_core::EditMode::Absolute(value),
                ..
            } => value.as_str() == Some("1234"),
            _ => false,
        }),
        "expected SetPath(\"1234\") from notify_text_edited, got {actions:?}"
    );

    // Non-matching paste does not alter the PIN draft.
    let mut bad = Clipboard {
        text: Some("abcd".into()),
        allow_write: true,
    };
    assert!(!native_clipboard_with_controls(
        &mut controls,
        &mut tree,
        &mut store,
        root,
        ClipboardIntent::Paste,
        &mut bad,
    ));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "1234");

    assert_eq!(drain_cues(&mut tree, |_| {}), 0);
}

fn mapping(size: [f32; 2], scale: f32) -> SurfaceMapping {
    let extent = size.map(|axis| axis * scale);
    SurfaceMapping::new(
        extent,
        Rect::new(0.0, 0.0, extent[0], extent[1]),
        scale,
        scale,
        [0.0; 4],
    )
}

fn editor_fixture(
    value: &str,
    config: TextEditConfig,
) -> (UiTree, NodeId, NodeId, TextLayoutCache) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = tree
        .spawn_child(
            root,
            NodeKind::Text(value.into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(200.0);
                style.height = Length::Px(32.0);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_text_input(editor, Some(config));
    assert!(tree.set_focus_in(root, editor));
    let mut text = test_text();
    let extent = [300.0, 100.0];
    SurfaceFrameInput::new(root, ViewportMetrics::new(extent), 3.0, 0.0)
        .with_mapping(mapping(extent, 3.0))
        .layout(&mut tree, &mut text);
    (tree, root, editor, text)
}

fn file_zone() -> (UiTree, NodeId, NodeId) {
    use fret_core::input::{DragKindId, DropTarget};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let zone = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    for (node, bounds) in [
        (root, Rect::new(0.0, 0.0, 200.0, 90.0)),
        (zone, Rect::new(20.0, 10.0, 40.0, 40.0)),
    ] {
        tree.node_mut(node)
            .and_then(|mut node| node.set_bounds(bounds))
            .unwrap();
    }
    tree.set_drop_target(zone, Some(DropTarget::new(DragKindId::EXTERNAL_FILES)));
    (tree, root, zone)
}

#[test]
fn browser_file_hover_and_drop_validate_the_live_offer() {
    use fret_core::{PseudoState, UiAction};
    use fret_host::browser::{BrowserDropEffect, BrowserFileDrop, BrowserFileMeta};
    use std::path::PathBuf;

    let (mut tree, root, zone) = file_zone();
    let channel = tree.intern_state_attr_channel("file-policy");
    for (name, value) in [
        ("data-accept", ".png"),
        ("data-max-files", "2"),
        ("data-max-file-size", "32"),
    ] {
        tree.set_state_attr(zone, channel, name, Some(value));
    }
    let coordinates = BrowserCoordinates {
        canvas_origin: [100.0, 40.0],
        visual_viewport_offset: [12.0, 6.0],
    };
    let point = [118.0, 54.0];
    assert_eq!(coordinates.canvas_point(point), [30.0, 20.0]);
    let mut dropper = BrowserFileDrop::<u32>::default();
    let png = BrowserFileMeta::new(r"../folder\..\图.PNG", "image/png", 32);
    let offer = std::slice::from_ref(&png);
    for _ in 0..2 {
        let result = dropper.drag_enter(&mut tree, root, coordinates, point, offer);
        assert_eq!(result.drop_effect, BrowserDropEffect::Copy);
        assert!(result.prevent_default && result.accepted_handles.is_empty());
    }
    dropper.drag_leave(&mut tree, root);
    assert!(tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
    dropper.drag_leave(&mut tree, root);
    dropper.drag_leave(&mut tree, root);
    assert!(!tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
    assert!(
        dropper
            .drag_over(&mut tree, root, coordinates, [0.0; 2], offer)
            .prevent_default
    );
    assert!(
        dropper
            .protected_hover(&mut tree, root, coordinates, point, true)
            .prevent_default
    );
    for batch in [
        vec![png.clone(); 3],
        vec![BrowserFileMeta::new("too.png", "", 33)],
        vec![BrowserFileMeta::new("fake.exe", "image/png", 1)],
        vec![BrowserFileMeta::new("..", "", 1)],
        vec![BrowserFileMeta::new("bad\0.png", "", 1)],
        vec![BrowserFileMeta::new("path/", "", 1)],
    ] {
        let hover = dropper.drag_over(&mut tree, root, coordinates, point, &batch);
        assert_eq!(hover.drop_effect, BrowserDropEffect::None);
        assert!(hover.prevent_default);
        assert_eq!(tree.state_attr(zone, "data-drop-rejected"), Some("true"));
        let result = dropper.drop_files(
            &mut tree,
            root,
            coordinates,
            point,
            batch.into_iter().map(|meta| (meta, 0)).collect(),
        );
        assert!(result.prevent_default);
        assert_eq!(result.drop_effect, BrowserDropEffect::None);
        assert!(result.accepted_handles.is_empty());
        assert!(tree.pending_actions().is_empty());
    }
    let hover = dropper.drag_over(&mut tree, root, coordinates, point, offer);
    assert!(hover.prevent_default);
    assert!(tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
    assert!(
        dropper
            .protected_hover(&mut tree, root, coordinates, point, true)
            .prevent_default
    );
    assert!(
        dropper
            .protected_hover(&mut tree, root, coordinates, point, false)
            .prevent_default
    );
    assert!(tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
    let result = dropper.drop_files(
        &mut tree,
        root,
        coordinates,
        point,
        vec![(png.clone(), 17), (png, 18)],
    );
    assert!(result.prevent_default);
    assert_eq!(result.drop_effect, BrowserDropEffect::Copy);
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::ExternalFileDrop { target, paths, .. }) if target == zone && paths == vec![PathBuf::from("图.PNG"); 2])
    );
    let ids = result.accepted_handles;
    assert_eq!(ids.len(), 2);
    assert!(ids[0] < ids[1]);
    assert_eq!(dropper.take_file(ids[0]), Some(17));
    assert_eq!(dropper.take_file(ids[0]), None);
    dropper.clear(&mut tree, root);
    assert_eq!(dropper.take_file(ids[1]), None);
    let after_clear = dropper.drop_files(
        &mut tree,
        root,
        coordinates,
        point,
        vec![(BrowserFileMeta::new("valid.png", "", 1), 19)],
    );
    assert!(after_clear.accepted_handles[0] > ids[1]);
}

#[test]
fn browser_file_handles_are_bounded_and_never_reused() {
    use fret_host::browser::{BrowserFileDrop, BrowserFileMeta};
    let (mut tree, root, _) = file_zone();
    let mut dropper = BrowserFileDrop::<usize>::default();
    let mut send = |dropper: &mut BrowserFileDrop<usize>, count| {
        let files = (0..count)
            .map(|i| (BrowserFileMeta::new("same.txt", "", 0), i))
            .collect();
        dropper
            .drop_files(&mut tree, root, Default::default(), [30.0, 20.0], files)
            .accepted_handles
    };
    let capacity = BrowserFileDrop::<usize>::CAPACITY;
    assert!(send(&mut dropper, capacity + 1).is_empty());
    let ids = send(&mut dropper, capacity);
    assert_eq!(ids.len(), capacity);
    let newest = send(&mut dropper, 1)[0];
    assert!(newest > ids[capacity - 1]);
    assert_eq!(dropper.take_file(ids[0]), None);
    assert_eq!(dropper.take_file(ids[1]), Some(1));
    assert_eq!(dropper.take_file(newest), Some(0));
}

#[test]
fn browser_gamepads_emit_only_seat_local_deltas_and_neutral_resets() {
    use fret_core::{
        GamepadAxis, InputEvent, NavDirection, SeatId, behaviors::ControllerGlyphFamily,
    };
    use fret_host::browser::{
        BrowserGamepadFamily as Family, BrowserGamepadPoller, BrowserGamepadSnapshot,
    };
    for (name, family) in [
        ("DualSense", Family::PlayStation),
        ("DualShock", Family::PlayStation),
        ("054C", Family::PlayStation),
        ("Nintendo", Family::Nintendo),
        ("Switch", Family::Nintendo),
        ("057e", Family::Nintendo),
        ("Xbox", Family::Xbox),
        ("XInput", Family::Xbox),
        ("045E", Family::Xbox),
        ("Unknown", Family::Generic),
    ] {
        assert_eq!(Family::from_id(name), family);
    }
    let mut first = BrowserGamepadSnapshot::standard(2, "DualSense");
    first.buttons = vec![(false, 0.0); 18];
    first.buttons[0] = (true, 1.0);
    first.buttons[12] = (true, 1.0);
    first.axes = vec![0.5, f32::NAN, 0.0, 0.0];
    let mut second = first.clone();
    second.index = 9;
    second.id = "Switch".into();
    second.buttons.fill((false, 0.0));
    second.buttons[7] = (true, 0.75);
    second.buttons[16] = (true, 1.0);
    second.axes = vec![0.0, 0.0, 0.0, -2.0];
    let mut poller = BrowserGamepadPoller::default();
    let primary = SeatId::PRIMARY;
    let other = SeatId(1);
    let events = poller.poll(&[second.clone(), first.clone()]);
    assert_eq!(poller.seat(2), Some(primary));
    assert_eq!(poller.seat(9), Some(other));
    assert_eq!(
        poller.glyphs().collect::<Vec<_>>(),
        [
            (primary, ControllerGlyphFamily::PlayStation),
            (other, ControllerGlyphFamily::Nintendo)
        ]
    );
    assert_eq!(
        events,
        [
            InputEvent::GamepadButton {
                seat: primary,
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false
            },
            InputEvent::GamepadNavigationHold {
                seat: primary,
                direction: Some(NavDirection::Up)
            },
            InputEvent::GamepadAxis {
                seat: primary,
                axis: GamepadAxis::LeftStickX,
                value: 0.5
            },
            InputEvent::GamepadButton {
                seat: other,
                button: KeyCode::GamepadR2,
                pressed: true,
                repeat: false
            },
            InputEvent::GamepadAxis {
                seat: other,
                axis: GamepadAxis::RightStickY,
                value: -1.0
            },
            InputEvent::GamepadAxis {
                seat: other,
                axis: GamepadAxis::R2,
                value: 0.75
            },
        ]
    );
    assert!(poller.poll(&[first.clone(), second.clone()]).is_empty());
    first.buttons[15].0 = true;
    assert_eq!(
        poller.poll(&[first.clone(), second.clone()]),
        [InputEvent::GamepadNavigationHold {
            seat: primary,
            direction: Some(NavDirection::UpRight)
        }]
    );
    first.connected = false;
    assert_eq!(
        poller.poll(&[first, second.clone()]),
        [
            InputEvent::GamepadButton {
                seat: primary,
                button: KeyCode::GamepadSouth,
                pressed: false,
                repeat: false
            },
            InputEvent::GamepadNavigationHold {
                seat: primary,
                direction: None
            },
            InputEvent::GamepadAxis {
                seat: primary,
                axis: GamepadAxis::LeftStickX,
                value: 0.0
            },
        ]
    );
    assert_eq!(poller.seat(2), None);
    assert_eq!(poller.seat(9), Some(other));
    let reset = poller.reset();
    assert_eq!(
        reset,
        [
            InputEvent::GamepadButton {
                seat: other,
                button: KeyCode::GamepadR2,
                pressed: false,
                repeat: false
            },
            InputEvent::GamepadAxis {
                seat: other,
                axis: GamepadAxis::RightStickY,
                value: 0.0
            },
            InputEvent::GamepadAxis {
                seat: other,
                axis: GamepadAxis::R2,
                value: 0.0
            },
        ]
    );
    assert!(poller.reset().is_empty());
    assert_eq!(poller.poll(std::slice::from_ref(&second)).len(), 3);
    assert_eq!(poller.poll(&[]), reset);
    second.standard_mapping = false;
    assert!(poller.poll(&[second]).is_empty());
}

#[test]
fn browser_gamepad_standard_buttons_and_slot_replacement() {
    use fret_core::{GamepadAxis, InputEvent, NavDirection, SeatId};
    use fret_host::browser::{BrowserGamepadPoller, BrowserGamepadSnapshot};

    let seat = SeatId::PRIMARY;
    let mut pad = BrowserGamepadSnapshot::standard(4, "Xbox");
    let mut poller = BrowserGamepadPoller::default();
    pad.buttons = vec![(true, 1.0); 18];
    let mut expected: Vec<_> = [
        KeyCode::GamepadSouth,
        KeyCode::GamepadEast,
        KeyCode::GamepadWest,
        KeyCode::GamepadNorth,
        KeyCode::GamepadL1,
        KeyCode::GamepadR1,
        KeyCode::GamepadL2,
        KeyCode::GamepadR2,
        KeyCode::GamepadSelect,
        KeyCode::GamepadStart,
        KeyCode::GamepadL3,
        KeyCode::GamepadR3,
    ]
    .into_iter()
    .map(|button| InputEvent::GamepadButton {
        seat,
        button,
        pressed: true,
        repeat: false,
    })
    .collect();
    // Opposing directions cancel. Neither system nor vendor buttons generate shortcuts.
    expected.extend(
        [GamepadAxis::L2, GamepadAxis::R2].map(|axis| InputEvent::GamepadAxis {
            seat,
            axis,
            value: 1.0,
        }),
    );
    assert_eq!(poller.poll(std::slice::from_ref(&pad)), expected);
    pad.buttons.clear();
    assert_eq!(
        poller.poll(std::slice::from_ref(&pad)).len(),
        expected.len()
    );
    pad.buttons.resize(15, (false, 0.0));
    pad.buttons[13].0 = true;
    pad.buttons[14].0 = true;
    let held = InputEvent::GamepadNavigationHold {
        seat,
        direction: Some(NavDirection::DownLeft),
    };
    let released = InputEvent::GamepadNavigationHold {
        seat,
        direction: None,
    };
    assert_eq!(
        poller.poll(std::slice::from_ref(&pad)),
        std::slice::from_ref(&held)
    );
    pad.id = "DualShock".into();
    assert_eq!(
        poller.poll(std::slice::from_ref(&pad)),
        [released.clone(), held]
    );
    pad.standard_mapping = false;
    assert_eq!(poller.poll(&[pad]), [released]);
    assert_eq!(poller.seat(4), None);
}

#[test]
fn browser_gamepad_replacement_orders_retirement_before_reconnect() {
    use fret_core::{InputEvent, SeatId};
    use fret_host::browser::{BrowserGamepadEvent, BrowserGamepadPoller, BrowserGamepadSnapshot};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut first = BrowserGamepadSnapshot::standard(3, "Pad A");
    first.buttons = vec![(true, 1.0)];
    let mut second = BrowserGamepadSnapshot::standard(3, "Xbox Pad B");
    second.buttons = vec![(false, 0.0), (true, 1.0)];
    let mut poller = BrowserGamepadPoller::default();
    let initial = poller.poll_events(std::slice::from_ref(&first)).to_vec();
    for event in &initial {
        event.apply_to(&mut tree, root);
    }
    let before = tree.seat_stamp(SeatId::PRIMARY);
    let replacement = poller.poll_events(std::slice::from_ref(&second));
    assert!(matches!(
        replacement,
        [
            BrowserGamepadEvent::Input(InputEvent::GamepadButton { pressed: false, .. }),
            BrowserGamepadEvent::Disconnected {
                seat: SeatId::PRIMARY
            },
            BrowserGamepadEvent::Connected {
                seat: SeatId::PRIMARY,
                ..
            },
            BrowserGamepadEvent::Input(InputEvent::GamepadButton { pressed: true, .. }),
        ]
    ));
    for event in replacement {
        event.apply_to(&mut tree, root);
    }
    assert_eq!(poller.seat(3), Some(SeatId::PRIMARY));
    assert_ne!(tree.seat_stamp(SeatId::PRIMARY), before);
}

#[test]
fn browser_gamepad_idle_poll_reuses_event_storage() {
    use fret_host::browser::BrowserGamepadPoller;
    let mut poller = BrowserGamepadPoller::default();
    assert!(poller.poll(&[]).is_empty());
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            assert!(poller.poll(&[]).is_empty());
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
#[test]
fn browser_gamepad_navigator_idle_poll_allocates_nothing() {
    use fret_host::browser::BrowserGamepadPoller;
    let navigator = web_sys::window().unwrap().navigator();
    let mut poller = BrowserGamepadPoller::default();
    assert!(poller.poll_navigator(&navigator).is_empty());
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            assert!(poller.poll_navigator(&navigator).is_empty());
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn browser_eyedropper_rejects_malformed_colors_and_stale_promises() {
    use fret_host::browser::{
        BrowserEyeDropperAvailability::*, BrowserEyeDropperOutcome::*, BrowserEyeDropperState,
        parse_srgb_hex,
    };
    use fret_render::Color;
    for value in [
        "",
        "123456",
        "#123",
        "#abcd",
        "#abcdef00",
        "#gg0000",
        " #012345",
        "#12345é",
        "#123456\n",
        "#+12345",
    ] {
        assert_eq!(parse_srgb_hex(value), None);
    }
    assert_eq!(parse_srgb_hex("#000000"), Some(Color::BLACK));
    assert_eq!(parse_srgb_hex("#FFFFFF"), Some(Color::WHITE));
    assert_eq!(
        parse_srgb_hex("#aB0080"),
        Some(Color::from_srgb8(171, 0, 128, 255))
    );
    let mut picker = BrowserEyeDropperState::default();
    assert_eq!(picker.begin(Unsupported), None);
    let first = picker.begin(Supported).unwrap();
    assert_eq!(picker.cancel(), Some(Cancelled));
    assert_eq!(picker.cancel(), None);
    let second = picker.begin(Supported).unwrap();
    assert!(second > first);
    assert_eq!(picker.complete(first, Sampled(Color::WHITE)), None);
    let third = picker.begin(Supported).unwrap();
    assert_eq!(picker.complete(second, Unavailable), None);
    assert_eq!(
        picker.complete(third, Sampled(Color::BLACK)),
        Some(Sampled(Color::BLACK))
    );
    assert_eq!(picker.complete(third, Cancelled), None);
    let blurred = picker.begin(Supported).unwrap();
    assert_eq!(picker.cancel(), Some(Cancelled));
    assert_eq!(picker.complete(blurred, Sampled(Color::WHITE)), None);
}

#[test]
fn browser_aria_rejects_stale_projection_callbacks() {
    use fret_core::SeatId;
    use fret_host::browser::AriaProjector;
    let (mut tree, root, editor, mut text) = editor_fixture("focus", TextEditConfig::default());
    let secondary = SeatId(7);
    assert!(tree.set_focus_for_seat(root, secondary, editor));
    SurfaceFrameInput::new(root, ViewportMetrics::new([300.0, 100.0]), 1.0, 0.0)
        .with_mapping(mapping([300.0, 100.0], 1.0))
        .layout(&mut tree, &mut text);
    let mut projector = AriaProjector::with_seat(secondary);
    projector.activate();
    let old = projector
        .project(&tree, root, Default::default(), None, |_| None)
        .nodes
        .into_iter()
        .find(|node| node.target.node == editor)
        .unwrap()
        .action_target;
    let current = projector
        .project(&tree, root, Default::default(), None, |_| None)
        .nodes
        .into_iter()
        .find(|node| node.target.node == editor)
        .unwrap()
        .action_target;
    assert!(!projector.focus_from_dom(
        &mut tree,
        &mut DataStore::new(),
        &mut BaseRuntime::default(),
        root,
        old,
    ));
    assert!(projector.focus_from_dom(
        &mut tree,
        &mut DataStore::new(),
        &mut BaseRuntime::default(),
        root,
        current,
    ));
    tree.retire_input_seat(secondary);
    assert!(!projector.focus_from_dom(
        &mut tree,
        &mut DataStore::new(),
        &mut BaseRuntime::default(),
        root,
        current,
    ));
}

#[test]
fn secondary_aria_focus_escapes_primary_focus_trap() {
    use fret_core::{SeatId, behaviors::FocusScope};
    use fret_host::browser::AriaProjector;
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let trap = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let inside = tree
        .spawn_child(
            trap,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    let outside = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.node_mut(outside)
        .unwrap()
        .set_semantics(Some(SemanticsNode::default().with(|node| {
            node.actions = SemanticsActions::FOCUS;
            node.role = SemanticsRole::Tab;
        })))
        .unwrap();
    tree.set_focus_scope(
        trap,
        Some(FocusScope {
            trap: true,
            ..Default::default()
        }),
    );
    assert!(tree.set_focus_in(root, inside));
    let seat = SeatId(7);
    assert!(!tree.semantic_action_allowed(root, outside, SemanticsActions::FOCUS));
    assert!(tree.semantic_action_allowed_for_seat(root, seat, outside, SemanticsActions::FOCUS,));
    let mut projector = AriaProjector::with_seat(seat);
    projector.activate();
    let target = projector
        .project(&tree, root, Default::default(), None, |_| None)
        .nodes
        .into_iter()
        .find(|node| node.target.node == outside)
        .unwrap()
        .action_target;
    assert!(projector.focus_from_dom(
        &mut tree,
        &mut DataStore::new(),
        &mut BaseRuntime::default(),
        root,
        target,
    ));
    assert_eq!(tree.focused_for_seat(seat), Some(outside));
    assert_eq!(tree.focused(), Some(inside));
}

#[test]
fn browser_seats_isolate_editor_sessions_keyboard_and_assistive_focus() {
    use fret_a11y::SemanticPresentation;
    use fret_core::{SeatId, semantics::LiveRegion};
    let (mut tree, root, first, mut text) = editor_fixture("", TextEditConfig::default());
    let second = tree
        .spawn_child(
            root,
            NodeKind::Text("".into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.0);
                style.height = Length::Px(32.0);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_text_input(second, Some(TextEditConfig::default()));
    let stop = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.focus_mode = FocusMode::All;
                style.width = Length::Px(24.0);
                style.height = Length::Px(24.0);
            }),
        )
        .unwrap();
    tree.set_control_semantics(
        second,
        Some(ControlSemantics {
            role: SemanticsRole::TextInput,
            active_descendant: Some(stop),
            live: Some(LiveRegion::Polite),
            ..Default::default()
        }),
    );
    let seat = SeatId(7);
    assert!(tree.set_focus_for_seat(root, seat, second));
    let extent = [480.0, 120.0];
    SurfaceFrameInput::new(root, ViewportMetrics::new(extent), 1.0, 0.0)
        .with_mapping(mapping(extent, 1.0))
        .layout(&mut tree, &mut text);
    let mut a = BrowserInput::default();
    let mut b = BrowserInput::with_seat(seat);
    assert_eq!(a.ime.seat(), SeatId::PRIMARY);
    assert_eq!(a.aria.seat(), SeatId::PRIMARY);
    assert_eq!(b.ime.seat(), seat);
    assert_eq!(b.aria.seat(), seat);
    let bounds = tree.bounds(second).unwrap();
    let point = [bounds.x + 4.0, bounds.y + 4.0];
    assert!(
        !a.ime
            .focus_on_pointer_down(&tree, root, point, |_| unreachable!())
    );
    assert!(b.ime.focus_on_pointer_down(&tree, root, point, |target| {
        assert_eq!(target.node, second);
    }));
    assert_eq!(
        SemanticPresentation::logical_focus(&tree, root),
        Some(first)
    );
    assert_eq!(
        SemanticPresentation::logical_focus_for_seat(&tree, root, seat),
        Some(second)
    );
    assert_eq!(tree.ime_query(root, &mut text).unwrap().node, first);
    assert_eq!(
        tree.ime_query_for_seat(root, seat, &mut text).unwrap().node,
        second
    );
    for (input, node) in [(&mut a, first), (&mut b, second)] {
        input.aria.activate();
        let snapshot = input
            .ime
            .synchronize(&tree, root, &mut text, Default::default())
            .unwrap();
        assert_eq!(snapshot.target.node, node);
        let projection = input.aria.project(
            &tree,
            root,
            Default::default(),
            Some(snapshot.target),
            |_| None,
        );
        assert_eq!(projection.focus, Some(AriaId::ImeProxy));
        assert_eq!(projection.ime_proxy.unwrap().target.node, node);
        assert!(input.ime.composition_start(&mut tree, root));
    }
    assert!(a.ime.composition_update(&mut tree, root, "あ", None));
    assert!(b.ime.composition_update(&mut tree, root, "文", None));
    assert!(a.ime.composition_end(&mut tree, root, "A", 10));
    assert!(tree.marked_range_utf16(second).is_some());
    assert!(b.ime.composition_end(&mut tree, root, "B", 11));
    for (input, value) in [(&mut a, "A"), (&mut b, "B")] {
        let snapshot = input
            .ime
            .synchronize(&tree, root, &mut text, Default::default())
            .unwrap();
        assert_eq!(snapshot.surrounding.unwrap().text, value);
    }
    let BrowserKeyDown::Dispatch(event) = b.key_down(
        KeyStroke::logical(KeyCode::Backspace, Default::default()),
        false,
        false,
        12,
        ShortcutPlatform::Control,
    ) else {
        panic!("expected a key event");
    };
    assert_eq!(b.ime.dispatch_key(&mut tree, root, event).seat, seat);
    assert_eq!(tree.text_edit(second).unwrap().draft(), "");
    assert!(
        b.ime
            .text_input(
                &mut tree,
                root,
                BrowserInputPhase::Input,
                BrowserTextEdit::Insert("C"),
                13
            )
            .consumed
    );
    assert_eq!(tree.text_edit(first).unwrap().draft(), "A");
    assert_eq!(tree.text_edit(second).unwrap().draft(), "C");
    assert!(b.ime.composition_start(&mut tree, root));
    assert!(b.ime.composition_update(&mut tree, root, "仮", None));
    assert!(b.ime.composition_update(&mut tree, root, "", None));
    assert!(b.ime.composition_update(&mut tree, root, "文", None));
    assert!(b.ime.composition_end(&mut tree, root, "", 14));
    assert!(tree.marked_range_utf16(second).is_none());
    assert_eq!(tree.text_edit(second).unwrap().draft(), "C");
    let primary = a
        .aria
        .project(&tree, root, Default::default(), None, |_| None);
    let secondary = b
        .aria
        .project(&tree, root, Default::default(), None, |_| None);
    fn find(projection: &AriaProjection, node: NodeId) -> &fret_host::browser::AriaNode {
        projection
            .nodes
            .iter()
            .find(|entry| entry.target.node == node)
            .unwrap()
    }
    assert_eq!(primary.focus.as_ref(), Some(&find(&primary, first).id));
    assert_eq!(secondary.focus.as_ref(), Some(&find(&secondary, second).id));
    assert_eq!(find(&primary, second).semantics.active_descendant, None);
    assert_eq!(find(&primary, second).semantics.live, Some(LiveRegion::Off));
    assert_eq!(
        find(&secondary, second).semantics.active_descendant,
        Some(stop)
    );
    assert_eq!(
        find(&secondary, second).semantics.live,
        Some(LiveRegion::Polite)
    );
    assert!(b.aria.focus_from_dom(
        &mut tree,
        &mut DataStore::new(),
        &mut BaseRuntime::default(),
        root,
        find(&secondary, stop).action_target
    ));
    assert_eq!(tree.focused_for_seat(seat), Some(stop));
    assert_eq!(tree.focused(), Some(first));
    assert!(
        b.ime
            .synchronize(&tree, root, &mut text, Default::default())
            .is_none()
    );
    b.ime.blur(&mut tree, root);
    assert_eq!(b.ime.seat(), seat);
    b.ime.set_seat(SeatId::PRIMARY);
    b.aria.set_seat(SeatId::PRIMARY);
    assert_eq!(
        b.ime
            .synchronize(&tree, root, &mut text, Default::default())
            .unwrap()
            .target
            .node,
        first
    );
    assert_eq!(b.aria.seat(), SeatId::PRIMARY);
}
