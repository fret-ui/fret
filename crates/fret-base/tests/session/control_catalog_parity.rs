//! Parity between the compiler's headless control contracts and both Base mount paths.

use std::collections::BTreeSet;

use fret_base::{
    BaseRuntime, CONTROL_TAGS, ControlEvent, ControlInput, PartId, PortMode,
    builtin_descriptor_catalog,
};
use fret_core::{
    ChangeSource, CommitPolicy, InputEvent, KeyCode, KeyStroke, NavDirection, SeatId, UiAction,
    UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    BlueprintError, DataStore, UiBlueprint, UiValue, parse_blueprint,
    patch::MountOptions,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
    schema::{BindingMode, Placement, TagDescriptor},
};

fn compiler_catalog<'a>(
    source: &str,
    descriptors: impl IntoIterator<Item = &'a TagDescriptor>,
) -> Result<UiBlueprint, BlueprintError> {
    let manifest = "\
[package]
name = 'catalog_parity'
version = '1.0.0'
role = 'app'
entry = 'main.fret'
[controls]
catalog = 'controls.json'
";
    let catalog = descriptors
        .into_iter()
        .map(|descriptor| descriptor.try_canonical_json().unwrap())
        .collect::<Vec<_>>()
        .join(",");
    UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml", manifest.to_owned()),
            ("main.fret", source.to_owned()),
            ("controls.json", format!("[{catalog}]")),
        ]
        .map(|(path, contents)| (path.to_owned(), contents.into_bytes())),
    )
}

#[test]
fn exported_control_descriptors_match_runtime_and_are_enforced_by_the_compiler() {
    let catalog = builtin_descriptor_catalog().unwrap();
    let runtime_keys: BTreeSet<_> = CONTROL_TAGS.iter().map(|spec| spec.tag).collect();
    assert_eq!(runtime_keys.len(), CONTROL_TAGS.len());
    assert_eq!(
        runtime_keys,
        catalog
            .iter()
            .map(|descriptor| descriptor.key.as_str())
            .collect()
    );
    for spec in CONTROL_TAGS {
        let tag = spec.tag;
        catalog
            .validate_runtime(spec, "fret-base")
            .unwrap_or_else(|error| panic!("{tag}: {error}"));
        let authored = catalog.get("fret-base", tag).unwrap();
        let runtime = spec
            .try_descriptor("fret-base", authored.contract, &authored.behavior)
            .unwrap();
        assert_eq!(
            authored.parts, runtime.parts,
            "{tag}: part names, placement and cardinality"
        );
        assert_eq!(
            authored.properties, runtime.properties,
            "{tag}: canonical properties, types and binding modes"
        );
        assert_eq!(
            authored.ports, runtime.ports,
            "{tag}: write and commit contracts"
        );
        assert_eq!(authored.events, runtime.events, "{tag}: event signatures");
        assert_eq!(authored.outputs, runtime.outputs, "{tag}: output contracts");

        // Compiling a bare tag exercises the compiler's JSON reader and lookup.
        // Required descendant parts must produce one diagnostic per missing part.
        let source = format!("@fret(1)\nexport component Main() {{ {tag} }}\n");
        let result = compiler_catalog(&source, [authored]);
        let required: Vec<_> = authored
            .parts
            .iter()
            .filter(|part| {
                part.placement() != Placement::Root
                    && part.min() > 0
                    && part.required_when().is_none_or(|part| part == "root")
            })
            .collect();
        if required.is_empty() && authored.properties.iter().all(|prop| !prop.required()) {
            result.unwrap_or_else(|error| panic!("{tag}: {error:#?}"));
        } else {
            let error =
                result.expect_err("the compiler must enforce required parts and properties");
            for part in required {
                let message = format!("`{tag}` requires part `{}`", part.id());
                assert!(
                    error
                        .diagnostics
                        .iter()
                        .any(|issue| issue.message.contains(&message)),
                    "{tag}: {message}: {error:#?}"
                );
            }
            for prop in authored.properties.iter().filter(|prop| prop.required()) {
                let name = prop.key().replace('-', "_");
                let message = format!("`{tag}` requires property `{name}`");
                assert!(
                    error
                        .diagnostics
                        .iter()
                        .any(|issue| issue.message.contains(&message)),
                    "{tag}: {message}: {error:#?}"
                );
            }
        }
    }
}

#[test]
fn native_compiler_recognition_matches_the_legacy_base_controls_and_core_editors() {
    // The compiler keeps its native recognition table private. Read only the
    // tag patterns in `Controller::for_tag` so this also detects compiler-only tags.
    let compiler = include_str!("../../../fret-compiler/src/model/nodes.rs");
    let (_, lookup) = compiler.split_once("fn for_tag(tag: &str)").unwrap();
    let (_, patterns) = lookup.split_once("Some(match tag {").unwrap();
    let (patterns, _) = patterns.split_once("_ => return None,").unwrap();
    let canonical = |name: &str| {
        let name = if name == "base_button" {
            "button"
        } else {
            name
        };
        name.bytes()
            .filter(|byte| !matches!(byte, b'_' | b'-'))
            .map(|byte| char::from(byte.to_ascii_lowercase()))
            .collect::<String>()
    };
    let names: BTreeSet<_> = patterns.split('"').skip(1).step_by(2).collect();
    for spec in CONTROL_TAGS {
        assert!(
            names.contains(spec.tag),
            "missing native tag `{}`",
            spec.tag
        );
    }
    let compiler: BTreeSet<_> = names.into_iter().map(canonical).collect();
    // TextInput and TextArea are Core editors, with write settlement supplied by fret-data.
    let runtime: BTreeSet<_> = CONTROL_TAGS
        .iter()
        .map(|spec| canonical(spec.tag))
        .chain([canonical("text_input"), canonical("text_area")])
        .collect();
    assert_eq!(compiler, runtime);
}

#[test]
fn compiler_catalog_checks_property_types_write_modes_and_event_output_types() {
    let catalog = builtin_descriptor_catalog().unwrap();
    let toggle = catalog.get("fret-base", "toggle").unwrap();
    assert!(
        toggle
            .effective_property("value")
            .unwrap()
            .modes()
            .contains(&BindingMode::Write)
    );
    let source = r#"@fret(1)
action observed(Bool)
export component Main() {
    state enabled: Bool = false
    out checked: Bool = &switch.value
    toggle &switch(value <=> enabled) {
        on change(next) => emit observed(next)
        frame @wire(headless::Toggle::Trigger) as part trigger
    }
}
"#;
    compiler_catalog(source, [toggle]).unwrap();
    for (before, after, message) in [
        ("value <=> enabled", "value: 7", "expression type"),
        ("value <=> enabled", "disabled <=> enabled", "binding mode"),
        (
            "out checked: Bool",
            "out checked: String",
            "expression type",
        ),
        (
            "action observed(Bool)",
            "action observed(String)",
            "expression type",
        ),
        (
            "frame @wire(headless::Toggle::Trigger) as part trigger",
            "frame as part trigger",
            "requires part `trigger`",
        ),
    ] {
        let error = compiler_catalog(&source.replace(before, after), [toggle]).unwrap_err();
        assert!(
            error
                .diagnostics
                .iter()
                .any(|issue| issue.message.contains(message)),
            "{after}: {error:#?}"
        );
    }
}

#[test]
fn toast_slot_tones_are_a_read_only_list_in_the_control_catalog() {
    let catalog = builtin_descriptor_catalog().unwrap();
    let viewport = catalog.get("fret-base", "toast_viewport").unwrap();
    let tones = viewport.value_output("slot_tones").unwrap();
    assert_eq!(tones.kind(), "List<String>?");
    assert_eq!(tones.source(), "root");
    assert!(viewport.effective_property("slot_tones").is_none());
    let source = r#"@fret(1)
export component Main() {
    out tones: List<String>? = &deck.slot_tones
    toast_viewport &deck {
        frame @wire(headless::ToastViewport::Item) as part item
    }
}
"#;
    let mount = |blueprint| {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        BaseRuntime::default()
            .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
            .map(|_| ())
    };
    mount(compiler_catalog(source, [viewport]).unwrap()).unwrap();
    assert!(compiler_catalog(&source.replace("List<String>?", "Bool?"), [viewport]).is_err());

    // A package catalog cannot change the element type accepted by the native host.
    let mut mismatched = viewport.clone();
    let tones = mismatched
        .outputs
        .iter_mut()
        .find(|output| output.key() == "slot_tones")
        .unwrap();
    *tones = tones.clone().with_kind("List<Int>?".into());
    let blueprint = compiler_catalog(
        &source.replace("List<String>?", "List<Int>?"),
        [&mismatched],
    )
    .unwrap();
    assert!(mount(blueprint).is_err());
}

#[test]
fn combobox_selected_labels_are_a_read_only_nullable_list_in_the_control_catalog() {
    let catalog = builtin_descriptor_catalog().unwrap();
    let combobox = catalog.get("fret-base", "combobox").unwrap();
    let labels = combobox.value_output("selected_labels").unwrap();
    assert_eq!(labels.kind(), "List<String?>?");
    assert_eq!(labels.source(), "root");
    assert!(combobox.effective_property("selected_labels").is_none());
    let source = r#"@fret(1)
export component Main() {
    out labels: List<String?>? = &combo.selected_labels
    combobox &combo(multiple: true, local_chip_items: [{ id: "a", label: "A" }]) {
        text_input @wire(headless::Combobox::Input) as part input
        col @wire(headless::Combobox::Content) as part content
    }
}
"#;
    compiler_catalog(source, [combobox]).unwrap();
    assert!(
        compiler_catalog(
            &source.replace("List<String?>?", "List<String>?"),
            [combobox]
        )
        .is_err()
    );
}

#[test]
fn carousel_meta_outputs_are_read_only_scalars_in_the_control_catalog() {
    let catalog = builtin_descriptor_catalog().unwrap();
    let carousel = catalog.get("fret-base", "carousel").unwrap();
    for (key, expected_kind) in [
        ("page_count", "Int"),
        ("can_prev", "Bool"),
        ("can_next", "Bool"),
    ] {
        let output = carousel.value_output(key).unwrap();
        assert_eq!(output.kind(), expected_kind, "{key}");
        assert_eq!(output.source(), "root", "{key}");
        assert!(carousel.effective_property(key).is_none(), "{key}");
    }
    let source = r#"@fret(1)
export component Main() {
    out pages: Int = &car.page_count
    out prev: Bool = &car.can_prev
    out next: Bool = &car.can_next
    carousel &car(snap_align: .center, drag_free: true, contain_scroll: true) {
        frame @wire(headless::Carousel::Viewport) as part viewport {
            row @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row @wire(headless::Carousel::Slide) as part slide {
                    button @wire(headless::Carousel::CarouselThumb) as part carousel_thumb
                }
                row @wire(headless::Carousel::Slide) as part slide {
                    button @wire(headless::Carousel::CarouselThumb) as part carousel_thumb
                }
            }
        }
    }
}
"#;
    compiler_catalog(source, [carousel]).unwrap();
    assert!(
        compiler_catalog(
            &source.replace("out pages: Int", "out pages: Bool"),
            [carousel]
        )
        .is_err()
    );
}

#[test]
fn radial_aim_outputs_match_the_compiler_fallback_and_are_read_only() {
    let catalog = builtin_descriptor_catalog().unwrap();
    let radial = catalog.get("fret-base", "radial_menu").unwrap();
    let source = r#"@fret(1)
export component Main() {
    out aimed: String? = &wheel.selected_item
    out position: Int? = &wheel.selected_index
    radial_menu &wheel {
        row(item_key: "east") @wire(headless::RadialMenu::Item) as part item
    }
}"#;
    for (name, kind) in [("selected_item", "String?"), ("selected_index", "Int?")] {
        let output = radial.value_output(name).unwrap();
        assert_eq!(output.kind(), kind);
        assert_eq!(output.source(), "root");
        assert!(radial.effective_property(name).is_none());
        assert!(!radial.ports.iter().any(|port| port.id() == name));
        let required = source.replace(kind, kind.trim_end_matches('?'));
        let writable = source.replace("&wheel {", &format!("&wheel({name}: null) {{"));
        let two_way = source.replace(
            "radial_menu &wheel {",
            &format!(
                "state x: {kind} = null
    radial_menu &wheel({name} <=> x) {{"
            ),
        );
        let writeback = source.replace("&wheel {", &format!("&wheel(value <=> &wheel.{name}) {{"));
        for invalid in [required, writable, two_way, writeback] {
            assert!(parse_blueprint(&invalid).is_err(), "{invalid}");
            assert!(compiler_catalog(&invalid, [radial]).is_err(), "{invalid}");
        }
    }
    parse_blueprint(source).unwrap();
    compiler_catalog(source, [radial]).unwrap();
}

#[test]
fn hover_lock_typewriter_and_slot_transfer_outputs_are_read_only_in_the_control_catalog() {
    let catalog = builtin_descriptor_catalog().unwrap();

    // Dialog must NOT expose hover-lock outputs (only tooltip and hover_card do).
    let dialog = catalog.get("fret-base", "dialog").unwrap();
    for key in ["locked", "lock_progress", "stack_depth"] {
        assert!(dialog.value_output(key).is_none(), "dialog.{key}");
    }
    let bad_dialog = r#"@fret(1)
export component Main() {
    out locked: Bool = &dlg.locked
    dialog &dlg {
        frame @wire(headless::Dialog::Content) as part content
    }
}"#;
    assert!(parse_blueprint(bad_dialog).is_err());

    for (tag, wire_prefix) in [("tooltip", "Tooltip"), ("hover_card", "HoverCard")] {
        let desc = catalog.get("fret-base", tag).unwrap();
        for (key, expected_kind) in [
            ("locked", "Bool"),
            ("lock_progress", "Ratio"),
            ("stack_depth", "Int"),
        ] {
            let output = desc.value_output(key).unwrap();
            assert_eq!(output.kind(), expected_kind, "{tag}.{key}");
            assert_eq!(output.source(), "root", "{tag}.{key}");
            assert!(desc.effective_property(key).is_none(), "{tag}.{key}");
        }
        let source = format!(
            r#"@fret(1)
export component Main() {{
    out locked: Bool = &tip.locked
    out progress: Ratio = &tip.lock_progress
    out depth: Int = &tip.stack_depth
    {tag} &tip {{
        frame @wire(headless::{wire_prefix}::Trigger) as part trigger
        frame @wire(headless::{wire_prefix}::Content) as part content
    }}
}}"#
        );
        parse_blueprint(&source).unwrap();
        compiler_catalog(&source, [desc]).unwrap();
        assert!(
            compiler_catalog(
                &source.replace("out progress: Ratio", "out progress: Bool"),
                [desc]
            )
            .is_err()
        );
        assert!(
            compiler_catalog(
                &source.replace("&tip {", "&tip(locked: true) {"),
                [desc]
            )
            .is_err()
        );
    }

    let typewriter = catalog.get("fret-base", "typewriter").unwrap();
    for (key, expected_kind) in [
        ("revealed_chars", "Int"),
        ("progress", "Ratio"),
        ("revealing", "Bool"),
    ] {
        let output = typewriter.value_output(key).unwrap();
        assert_eq!(output.kind(), expected_kind, "typewriter.{key}");
        assert_eq!(output.source(), "root", "typewriter.{key}");
        assert!(typewriter.effective_property(key).is_none(), "typewriter.{key}");
    }
    let tw_source = r#"@fret(1)
export component Main() {
    out chars: Int = &tw.revealed_chars
    out progress: Ratio = &tw.progress
    out revealing: Bool = &tw.revealing
    typewriter &tw(text: "Hello") {
        text("") @wire(headless::Typewriter::Text) as part text
    }
}"#;
    parse_blueprint(tw_source).unwrap();
    compiler_catalog(tw_source, [typewriter]).unwrap();
    assert!(
        compiler_catalog(
            &tw_source.replace("out progress: Ratio", "out progress: String"),
            [typewriter]
        )
        .is_err()
    );

    let slot_transfer = catalog.get("fret-base", "slot_transfer").unwrap();
    let dragging = slot_transfer.value_output("dragging").unwrap();
    assert_eq!(dragging.kind(), "Bool");
    assert_eq!(dragging.source(), "root");
    assert!(slot_transfer.effective_property("dragging").is_none());
    let st_source = r#"@fret(1)
export component Main() {
    out dragging: Bool = &st.dragging
    slot_transfer &st {
        row(item_key: "a") @wire(headless::SlotTransfer::Slot) as part slot
    }
}"#;
    parse_blueprint(st_source).unwrap();
    compiler_catalog(st_source, [slot_transfer]).unwrap();
    assert!(
        compiler_catalog(
            &st_source.replace("out dragging: Bool", "out dragging: Int"),
            [slot_transfer]
        )
        .is_err()
    );
}

const FAMILIES: &str = r#"@fret(1)
action pressed()
export component Main() {
    state toggled: Bool = false
    state checked: Bool = false
    state slider_value: Number = 2.0
    state input_value: String = "start"
    col(w: 360px, h: 900px) {
        base_button &pressable(loading: false, size: 28px) {
            on press => emit pressed()
            frame &button_trigger(size: 24px) @wire(headless::Button::Trigger) as part trigger
        }
        checkbox &check(value <=> checked) {
            frame &check_trigger(size: 24px) @wire(headless::Checkbox::Trigger) as part trigger
            frame &check_indicator(size: 8px) @wire(headless::Checkbox::Indicator) as part indicator
        }
        toggle &switch(value <=> toggled) {
            frame &switch_trigger(size: 24px) @wire(headless::Toggle::Trigger) as part trigger
            frame &switch_icon(size: 8px) @wire(headless::Toggle::Icon) as part icon
        }
        slider &range(value <=> slider_value, min: 0, max: 10, step: 2, orientation: .vertical, w: 40px, h: 60px) {
            frame &range_track(w: 8px, h: 40px) @wire(headless::Slider::Track) as part track
            frame &range_thumb(size: 12px) @wire(headless::Slider::Thumb) as part thumb
        }
        tabs &pages(default_value: "first", activation: .manual) {
            row &tab_strip @wire(headless::Tabs::Strip) as part strip {
                frame &tab_button(item_key: "first", size: 24px) @wire(headless::Tabs::Tab) as part tab
            }
            frame &tab_panel(item_key: "first", size: 24px) @wire(headless::Tabs::Panel) as part panel
        }
        select &choice(default_value: "one", placement_gap: 8) {
            frame &select_trigger(size: 24px) @wire(headless::Select::Trigger) as part trigger
            col &select_content @wire(headless::Select::Content) as part content {
                text &select_option("One", item_key: "one", h: 24px) @wire(headless::Select::Option) as part option
            }
        }
        combobox &combo(close_on_select: false) {
            text_input &combo_input(w: 100px, h: 24px) @wire(headless::Combobox::Input) as part input
            col &combo_content @wire(headless::Combobox::Content) as part content {
                text &combo_option("One", item_key: "one", h: 24px) @wire(headless::Combobox::Option) as part option
            }
        }
        dialog &dialog(scrim_blur: 6px) {
            frame &dialog_trigger(size: 24px) @wire(headless::Dialog::Trigger) as part trigger
            frame &dialog_content(size: 80px) @wire(headless::Dialog::Content) as part content {
                frame &dialog_close(size: 16px) @wire(headless::Dialog::Close) as part close
            }
        }
        popover &popup(side: .bottom, align: .end) {
            frame &popup_trigger(size: 24px) @wire(headless::Popover::Trigger) as part trigger
            frame &popup_content(size: 48px) @wire(headless::Popover::Content) as part content
        }
        tooltip &tip(delay: 150ms) {
            frame &tip_trigger(size: 24px) @wire(headless::Tooltip::Trigger) as part trigger
            frame &tip_content(size: 48px) @wire(headless::Tooltip::Content) as part content
        }
        menu &menu(close_on_select: false) {
            frame &menu_trigger(size: 24px) @wire(headless::Menu::Trigger) as part trigger
            col &menu_content @wire(headless::Menu::Content) as part content {
                frame &menu_item(size: 24px) @wire(headless::Menu::Item) as part item
            }
        }
        accordion &disclosure(collapsible: true) {
            frame &accordion_trigger(item_key: "one", size: 24px) @wire(headless::Accordion::Trigger) as part trigger
            frame &accordion_content(item_key: "one", size: 24px) @wire(headless::Accordion::Content) as part content
        }
        tree_view &outline(row_height: 24px, selection_mode: .multiple, w: 160px, h: 60px) {
            col &tree_content(w: .fill, h: .fill) @wire(headless::TreeView::Content) as part content
        }
        text_input &editor(value <=> input_value using .change, w: 100px, h: 24px)
        drag_number &number(default_value: 4.0, precision: 2) {
            text_input &number_input(w: 100px, h: 24px) @wire(headless::DragNumber::Input) as part input
            frame &number_handle(size: 24px) @wire(headless::DragNumber::Handle) as part handle
        }
        pin_input &pin(length: 4, pattern: .numeric, default_value: "12") {
            text_input &pin_input(w: 100px, h: 24px) @wire(headless::PinInput::Input) as part input
        }
        radial_menu &radial(deadzone: 16px) {
            frame &radial_item(item_key: "one", size: 24px) @wire(headless::RadialMenu::Item) as part item
        }
        toast_viewport &toast(swipe_direction: .right) {
            frame &toast_item(item_key: "message", size: 24px) @wire(headless::ToastViewport::Item) as part item
        }
        split_pane &split(default_value: 0.4, orientation: .horizontal, w: 160px, h: 28px) {
            frame &split_first @wire(headless::SplitPane::First) as part first
            frame &split_handle(w: 8px) @wire(headless::SplitPane::Handle) as part handle
            frame &split_second @wire(headless::SplitPane::Second) as part second
        }
    }
}
"#;

#[test]
fn exported_catalog_accepts_native_control_keywords_and_units() {
    let catalog = builtin_descriptor_catalog().unwrap();
    compiler_catalog(FAMILIES, catalog.iter()).unwrap_or_else(|error| panic!("{error:#?}"));
}

type ExpectedParts = &'static [(&'static str, &'static str)];

const PARTS: &[(&str, &str, ExpectedParts)] = &[
    ("pressable", "base_button", &[("trigger", "button_trigger")]),
    (
        "check",
        "checkbox",
        &[
            ("trigger", "check_trigger"),
            ("indicator", "check_indicator"),
        ],
    ),
    (
        "switch",
        "toggle",
        &[("trigger", "switch_trigger"), ("icon", "switch_icon")],
    ),
    (
        "range",
        "slider",
        &[("track", "range_track"), ("thumb", "range_thumb")],
    ),
    (
        "pages",
        "tabs",
        &[
            ("strip", "tab_strip"),
            ("tab", "tab_button"),
            ("panel", "tab_panel"),
        ],
    ),
    (
        "choice",
        "select",
        &[
            ("trigger", "select_trigger"),
            ("content", "select_content"),
            ("option", "select_option"),
        ],
    ),
    (
        "combo",
        "combobox",
        &[
            ("input", "combo_input"),
            ("content", "combo_content"),
            ("option", "combo_option"),
        ],
    ),
    (
        "dialog",
        "dialog",
        &[
            ("trigger", "dialog_trigger"),
            ("content", "dialog_content"),
            ("close", "dialog_close"),
        ],
    ),
    (
        "popup",
        "popover",
        &[("trigger", "popup_trigger"), ("content", "popup_content")],
    ),
    (
        "tip",
        "tooltip",
        &[("trigger", "tip_trigger"), ("content", "tip_content")],
    ),
    (
        "menu",
        "menu",
        &[
            ("trigger", "menu_trigger"),
            ("content", "menu_content"),
            ("item", "menu_item"),
        ],
    ),
    (
        "disclosure",
        "accordion",
        &[
            ("trigger", "accordion_trigger"),
            ("content", "accordion_content"),
        ],
    ),
    ("outline", "tree_view", &[("content", "tree_content")]),
    (
        "number",
        "drag_number",
        &[("input", "number_input"), ("handle", "number_handle")],
    ),
    ("pin", "pin_input", &[("input", "pin_input")]),
    ("radial", "radial_menu", &[("item", "radial_item")]),
    ("toast", "toast_viewport", &[("item", "toast_item")]),
    (
        "split",
        "split_pane",
        &[
            ("first", "split_first"),
            ("handle", "split_handle"),
            ("second", "split_second"),
        ],
    ),
];

#[test]
fn representative_families_attach_discover_parts_and_write_back_in_both_mounts() {
    let program = parse_blueprint(FAMILIES)
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap();
    let bundle =
        FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default()).unwrap();
    let mut snapshots = Vec::new();
    for label in ["source", "bundle"] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let mut mount = if label == "source" {
            let mount = program
                .mount(
                    &mut tree,
                    &mut store,
                    "Main",
                    MountOptions::default().with(|options| options.track_changes = true),
                )
                .unwrap();
            base.attach(&mut tree, &mut store, &mount).unwrap();
            mount
        } else {
            let mount = bundle
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default()
                        .with_tags(CONTROL_TAGS)
                        .with_actions(&["pressed"])
                        .with(|options| options.capture_properties = true),
                )
                .unwrap();
            base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
            mount
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([360.0, 900.0])));
        base.sync_layout(&mut tree);
        let root = mount.root();
        let mut observed = Vec::new();
        for &(handle, tag, parts) in PARTS {
            let node = mount.named_node(handle).unwrap();
            let id = base
                .control(node)
                .unwrap_or_else(|| panic!("{label}: missing controller for {tag}"));
            let state = base.state(id).unwrap();
            assert_eq!(state.spec().tag, tag, "{label}: {handle}");
            assert_eq!(state.parts().len(), parts.len(), "{label}: {tag}");
            for &(name, handle) in parts {
                assert_eq!(
                    state.part(PartId(name)),
                    Some(mount.named_node(handle).unwrap()),
                    "{label}: {tag}.{name}"
                );
            }
            observed.push((state.port().mode(), state.accepted_value().clone()));
        }
        snapshots.push(observed);
        for (handle, property, expected) in [
            ("pressable", "loading", false.into()),
            ("range", "orientation", "vertical".into()),
            ("pages", "activation", "manual".into()),
            ("combo", "close-on-select", false.into()),
            ("popup", "align", "end".into()),
            ("number", "precision", UiValue::I64(2)),
            ("pin", "pattern", "numeric".into()),
            ("toast", "swipe-direction", "right".into()),
        ] {
            assert_eq!(
                mount.active_prop(&store, mount.named_node(handle).unwrap(), property),
                Some(expected),
                "{label}: {handle}.{property}"
            );
        }

        for (handle, target) in [("switch", "switch_trigger"), ("check", "check_trigger")] {
            let node = mount.named_node(handle).unwrap();
            let write = mount.write_binding(node, "value").unwrap();
            let id = base.control(node).unwrap();
            assert_eq!(
                base.state(id).unwrap().port().mode(),
                PortMode::TwoWay,
                "{label}: {handle}"
            );
            assert_eq!(write.commit(), CommitPolicy::Change, "{label}: {handle}");
            assert_eq!(
                store.get(write.path()),
                Some(&false.into()),
                "{label}: {handle}"
            );
            assert!(
                base.handle(
                    &mut tree,
                    &mut store,
                    root,
                    ControlInput::new(
                        mount.named_node(target).unwrap(),
                        ChangeSource::Keyboard,
                        SeatId::PRIMARY,
                        ControlEvent::Activate
                    )
                )
                .is_some(),
                "{label}: no edit for {handle}"
            );
            publish(&mut base, &mut tree, &mut store, &mut mount);
            assert_eq!(
                store.get(write.path()),
                Some(&true.into()),
                "{label}: writeback for {handle}"
            );
            assert_eq!(
                base.state(id).unwrap().accepted_value(),
                &true.into(),
                "{label}: settled {handle}"
            );
            assert_eq!(mount.active_prop(&store, node, "value"), Some(true.into()));
        }

        let slider = mount.named_node("range").unwrap();
        let slider_id = base.control(slider).unwrap();
        let write = mount.write_binding(slider, "value").unwrap();
        assert_eq!(
            base.state(slider_id).unwrap().port().mode(),
            PortMode::TwoWay
        );
        assert_eq!(write.commit(), CommitPolicy::Change);
        assert_eq!(store.get(write.path()), Some(&2.0.into()));
        assert!(tree.set_focus_in(root, mount.named_node("range_thumb").unwrap()));
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                key_down(KeyCode::Arrow(NavDirection::Up)),
                Default::default(),
            )
            .consumed,
            "{label}: slider arrow"
        );
        publish(&mut base, &mut tree, &mut store, &mut mount);
        assert_eq!(
            store.get(write.path()),
            Some(&4.0.into()),
            "{label}: slider writeback"
        );
        assert_eq!(base.state(slider_id).unwrap().accepted_value(), &4.0.into());
        assert_eq!(mount.active_prop(&store, slider, "value"), Some(4.0.into()));

        assert!(tree.set_focus_in(root, mount.named_node("button_trigger").unwrap()));
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                key_down(KeyCode::Enter),
                Default::default(),
            )
            .consumed,
            "{label}: Button Enter"
        );
        let actions = publish(&mut base, &mut tree, &mut store, &mut mount);
        let [
            UiAction::Trigger {
                action,
                payload: None,
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("{label}: expected one Button action, got {actions:?}");
        };
        assert_eq!(store.action_interner().resolve(*action), Some("pressed"));

        let editor = mount.named_node("editor").unwrap();
        let write = mount.write_binding(editor, "value").unwrap();
        assert_eq!(
            tree.text_edit(editor).unwrap().draft(),
            "start",
            "{label}: native TextInput"
        );
        assert!(tree.set_focus_in(root, editor));
        assert!(tree.set_text_selection_utf16(editor, [0, 5]));
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::TextCommit("changed".into()),
                Default::default(),
            )
            .consumed,
            "{label}: TextInput commit"
        );
        publish(&mut base, &mut tree, &mut store, &mut mount);
        assert_eq!(
            store.get(write.path()),
            Some(&"changed".into()),
            "{label}: TextInput writeback"
        );
    }
    assert_eq!(
        snapshots[0], snapshots[1],
        "initial port modes and accepted values"
    );
}

fn key_down(key: KeyCode) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Default::default()),
        repeat: false,
    }
}

fn publish(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &mut MountedBundle,
) -> Vec<UiAction> {
    if mount.module().is_some() {
        base.flush(tree, store, mount).unwrap();
        store
            .publish_frame(tree, [mount])
            .unwrap()
            .into_actions()
            .collect()
    } else {
        let batch = store.publish_frame(tree, []).unwrap();
        base.flush_bundle(tree, store, mount).unwrap();
        base.settle_bundle_edits(tree, store, mount, batch.settlements());
        batch.into_actions().collect()
    }
}

#[test]
fn controller_schema_matches_runtime() {
    use fret_base::CONTROL_SPECS;
    use fret_compiler::hir::WireRole;
    use fret_compiler::hir::wire_table::{self, CONTROLLERS};

    assert_eq!(CONTROLLERS.len(), 50);
    assert_eq!(CONTROLLERS.len(), CONTROL_TAGS.len());
    assert_eq!(CONTROLLERS.len(), CONTROL_SPECS.len());
    for (i, spec) in CONTROLLERS.iter().enumerate() {
        let runtime = &CONTROL_SPECS[i];
        assert_eq!(spec.id.0 as usize, i + 1);
        assert_eq!(CONTROL_TAGS[i].wire_id(), spec.id.0);
        assert_eq!(runtime.wire_id(), spec.id.0);
        assert_eq!(
            usize::from(fret_data::CONTROLLER_ROLE_COUNTS[i]),
            runtime.parts.len()
        );
        assert_eq!(spec.tag, CONTROL_TAGS[i].tag);
        assert_eq!(spec.tag, runtime.tag);
        assert_eq!(spec.roles.len(), runtime.parts.len());
        assert_eq!(
            CONTROL_TAGS[i].projections(),
            runtime.projections,
            "{}",
            spec.tag
        );
        for projection in runtime.projections {
            if let Some(id) = projection.part() {
                assert!(
                    runtime.parts.iter().any(|part| part.id() == id),
                    "{}: {id:?}",
                    spec.tag
                );
            }
        }
        let constraints = CONTROL_TAGS[i].parts();
        assert_eq!(constraints.len(), spec.roles.len());
        for (j, (role, part)) in spec.roles.iter().zip(runtime.parts).enumerate() {
            let wire = WireRole::from_ids(spec.id.0, (j + 1) as u8).unwrap();
            assert_eq!(wire, role.wire);
            let endpoint = fret_data::WireAttachment::from_present(spec.id.0, wire.role.0).unwrap();
            assert_eq!(CONTROL_TAGS[i].wire_role(endpoint), Some(role.name));
            assert_eq!(WireRole::lookup(spec.name, role.nominal), Some(wire));
            let constraint = &constraints[j];
            assert_eq!(role.name, constraint.name());
            assert_eq!(role.max_count.map(usize::from), constraint.max_count());
            assert_eq!(
                constraint.min_count(),
                usize::from(matches!(
                    role.cardinality,
                    wire_table::Cardinality::One | wire_table::Cardinality::OneOrMore
                ))
            );
            assert_eq!(
                role.paired_role
                    .map(|p| spec.roles[usize::from(p.0) - 1].name),
                constraint.paired_key()
            );
            assert_eq!(constraint.required_when(), part.required_when());
            assert_eq!(constraint.placement(), part.placement());
            assert_eq!(constraint.role(), part.role());
            assert_eq!(constraint.routes(), role.routes);
            assert!(!constraint.live_bindings());
            assert_eq!(role.name, part.name());
            assert_eq!(
                format!("{:?}", role.placement),
                format!("{:?}", part.placement())
            );
            assert_eq!(
                format!("{:?}", role.cardinality),
                format!("{:?}", part.cardinality())
            );
            assert_eq!(
                format!("{:?}", role.ownership),
                format!("{:?}", part.role())
            );
            assert_eq!(role.routes, part.routes());
            assert_eq!(part.required_when(), None);
            assert_eq!(
                role.projected,
                runtime
                    .projections
                    .iter()
                    .any(|p| p.part() == Some(part.id()))
            );
        }
    }
    assert_eq!(
        CONTROLLERS.iter().map(|c| c.roles.len()).sum::<usize>(),
        227
    );
    // Pin root and part projection order, semantics, pseudo-state bits and output keys.
    let mut bytes = Vec::new();
    for spec in CONTROL_SPECS.iter() {
        bytes.extend_from_slice(format!("{:?}", spec.projections).as_bytes());
    }
    assert_eq!(fret_compiler::blake3_64(&bytes), 12996223178520590741);
    for (c, r) in [(0, 0), (1, 0), (0, 1), (30, 1), (255, 1), (26, 7)] {
        assert!(WireRole::from_ids(c, r).is_none());
    }
    assert_eq!(WireRole::lookup("Tabs", "Panel"), WireRole::from_ids(26, 3));
}

#[test]
fn command_palette_query_port_is_writable_in_explicit_catalog() {
    let catalog = builtin_descriptor_catalog().unwrap();
    let palette = catalog.get("fret-base", "command_palette").unwrap();
    let query_prop = palette
        .properties
        .iter()
        .find(|prop| prop.key() == "query")
        .expect("command_palette query property");
    assert!(query_prop.modes().contains(&BindingMode::Write));
    assert!(query_prop.forward());
    let query_port = palette
        .ports
        .iter()
        .find(|port| port.id() == "query")
        .expect("command_palette query port");
    assert_eq!(query_port.request(), Some("query_change"));
    assert_eq!(
        query_port.commit(),
        vec![
            fret_data::schema::CommitPolicy::Change,
            fret_data::schema::CommitPolicy::Blur,
            fret_data::schema::CommitPolicy::Enter,
        ]
    );
    for source in [
        r#"@fret(1)
export component Main() {
    state q: String = ""
    command_palette(query <=> q using .change) {
        col @wire(headless::CommandPalette::Content) {
            text_input @wire(headless::CommandPalette::Input)
        }
    }
}
"#,
        r#"@fret(1)
export component Main(inout? q: String) {
    command_palette(query <=>? q using .enter) {
        col @wire(headless::CommandPalette::Content) {
            text_input @wire(headless::CommandPalette::Input)
        }
    }
}
"#,
    ] {
        compiler_catalog(source, [palette])
            .unwrap_or_else(|error| panic!("catalog compile failed: {error:#?}"));
    }
}
