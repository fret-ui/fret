//! 7-Dimension Official Component Completeness Matrix for `@fret_ui/app`.

use fret_core::{
    KeyCode, PseudoState,
    input::NavDirection,
    layout::Direction,
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::Color;
use fret_test::Finder;

use super::{
    ExecutedCoverage, assert_clean_at, assert_hover_press_disabled_actions,
    assert_interactive_a11y_roles_and_names, assert_interactive_owner,
    assert_locale_catalog_key_parity, assert_no_plain_text, assert_tab_focus_ring,
    assert_text_present, find_button, measure_text_node_ink, mount_with_arabic_catalogs,
    press_key_up, resolve_accessible_name, switch_locale,
};
use crate::craft_harness::{
    CraftMatrix, LayoutCheck, MatrixCase, SceneBuilder,
    assert_drawlist_text_contrast_with_required, keyed, only, rects_overlap, required_bounds,
    required_text,
};

#[test]
fn app_bidirectional_exported_catalog_is_complete() {
    let mut coverage = ExecutedCoverage::new("fret-ui-app");

    // Mount official App showcase stories covering core controls, overlays, datetime, collections,
    // pin/tag inputs, surfaces, and workspace.
    for (uri, viewport) in [
        ("@fret_ui/stories/src/app/controls.fret", (960.0, 720.0)),
        ("@fret_ui/stories/src/app/overlays.fret", (960.0, 720.0)),
        ("@fret_ui/stories/src/app/datetime.fret", (960.0, 720.0)),
        ("@fret_ui/stories/src/app/collections.fret", (960.0, 720.0)),
        ("@fret_ui/stories/src/app/pin_input.fret", (760.0, 540.0)),
        ("@fret_ui/stories/src/app/tag_input.fret", (760.0, 540.0)),
        ("@fret_ui/stories/src/app/surfaces.fret", (960.0, 720.0)),
        ("@fret_ui/stories/src/app/craft.fret", (960.0, 720.0)),
        ("@fret_ui/stories/src/app/workspace.fret", (1220.0, 990.0)),
        ("@fret_ui/stories/src/app/app_shell.fret", (900.0, 440.0)),
        (
            "@fret_ui/stories/src/app/compound_carousel.fret",
            (960.0, 760.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_choices.fret",
            (920.0, 460.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_menus.fret",
            (920.0, 520.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_overlays.fret",
            (920.0, 480.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_popovers.fret",
            (920.0, 480.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_sortable.fret",
            (1040.0, 720.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_disclosure_and_selection.fret",
            (980.0, 680.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_command_and_table.fret",
            (1120.0, 820.0),
        ),
        (
            "@fret_ui/stories/src/app/compound_release_console.fret",
            (1120.0, 820.0),
        ),
    ] {
        coverage.mount_and_record_story(uri, viewport);
    }

    // Mount explicit matrix coverage entries for every App component not directly instantiated
    // in the stories above plus required direct mounts (`PasswordInput`, `CardFrame`, `Gallery`).
    let extra_source = r#"@fret(1)
import {
    Accordion, ActionBar, AppTokens, Button, CardFrame, Collapsible, CommandGroup, CommandOption,
    CommandSeparator, ConfirmDialog, DataGrid, Drawer, FieldGroup, Frame, FramePanel, KbdSequence,
    ListRow, PageHeader, PasswordInput, RadioGroup, RadioGroupIndicator, RadioGroupItem,
    RadioGroupRoot, SettingsRow, Sheet, Slider, Submenu, TextArea,
    ToggleGroup, Toolbar, Tooltip, TooltipProvider, VirtualGrid, VirtualList, light,
} from "@fret_ui/app"
import { Gallery } from "@fret_ui/app/gallery"

export component CoreExtras() {
    state acc: RowKey? = 1u64
    state confirm_open: Bool = false
    state drawer_open: Bool = false
    state sheet_open: Bool = false
    state slider_val: Number = 48.0
    state notes: String = "Coverage notes"
    state tg: RowKey? = 1u64
    state radio_sel: RowKey? = 1u64
    state grid_sel: RowKey? = 1u64
    state grid_keys: List<RowKey> = []
    state password: Secret<String> = "hunter2"
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        PageHeader(title: "Settings", description: "Workspace defaults")
        Toolbar(label: "Formatting") {
            Button(label: "Bold")
        }
        ToggleGroup(
            label: "Alignment",
            selected <=> tg,
            items: [{ id: 1u64, label: "Left" }, { id: 2u64, label: "Center" }],
        )
        RadioGroup(
            label: "Plan",
            selected <=> radio_sel,
            items: [{ id: 1u64, label: "Standard" }, { id: 2u64, label: "Pro" }],
        )
        RadioGroupRoot::<RowKey>(label: "Tier", selected <=> radio_sel) {
            RadioGroupItem::<RowKey>(value: 1u64, label: "Custom") {
                fill indicator {
                    RadioGroupIndicator()
                }
            }
        }
        FieldGroup(title: "Credentials", description: "Account security") {
            PasswordInput(value <=> password, label: "Passphrase", allow_reveal: true, show_submit: true)
        }
        SettingsRow(label: "Auto-sync", description: "Keep local assets mirrored")
        ListRow(title: "Build target", subtitle: "Desktop x64")
        Slider(value <=> slider_val, label: "Volume")
        TextArea(value <=> notes, label: "Notes")
        Accordion(
            expanded <=> acc,
            items: [{ id: 1u64, label: "General", content: "Accordion body" }],
        )
        Collapsible(label: "Advanced") {
            text("Collapsible body")
        }
        DataGrid(
            label: "Metrics",
            selection <=> grid_sel,
            selected_keys <=> grid_keys,
        ) {
            fill tile { text("Tile") }
        }
        Frame(title: "Frame title", description: "Frame desc") {
            FramePanel {
                text("Inside panel")
            }
        }
        CardFrame(title: "Card frame", description: "Card frame body") {
            text("Card frame content")
        }
        Submenu(show_arrow: true, item: { id: 1u64, label: "Export", items: [{ id: 2u64, label: "PNG" }] })
        TooltipProvider(delay_ms: 80, skip_delay_ms: 220) {
            Tooltip(trigger_label: "Help", message: "View export formats", show_arrow: true)
            Tooltip(trigger_label: "History", message: "View recent exports", show_arrow: true)
        }
        ActionBar {
            Button(label: "Save")
        }
        ConfirmDialog(open <=> confirm_open, title: "Confirm reset")
        Drawer(open <=> drawer_open, title: "Inspector drawer") {
            text("Drawer body")
        }
        Sheet(open <=> sheet_open, title: "Details sheet") {
            text("Sheet body")
        }
        command_palette(open: true) {
            col @wire(headless::CommandPalette::Content) {
                text_input @wire(headless::CommandPalette::Input)
                CommandGroup(heading: "Actions") {
                    CommandOption(item: { id: 1u64, label: "Export PNG" })
                }
                CommandSeparator()
            }
        }
        VirtualGrid::<String>(adapter: null, label: "Available cells", h: 96dp) {
            fill cell(row: r, col: c) { text(f"{r}/{c}", selectable: false) }
        }
        VirtualList::<String>(adapter: null, label: "Dynamic virtual rows", empty: true, h: 96dp)
        KbdSequence(strokes: ["Primary+K", "Primary+S"], active_prefix: "Primary+K")
    }
}

export component GalleryEntry() {
    Gallery(w: 100%, h: 100%)
}
"#;
    coverage.mount_and_record_entries(
        "app_extras",
        extra_source,
        &[
            ("CoreExtras", (840.0, 960.0)),
            ("GalleryEntry", (960.0, 720.0)),
        ],
        |_| DataStore::new(),
    );

    coverage.assert_complete(&[
        "PasswordInput",
        "CardFrame",
        "Accordion",
        "Collapsible",
        "ConfirmDialog",
        "DataGrid",
        "Drawer",
        "Sheet",
        "Slider",
        "TextArea",
        "ToggleGroup",
        "Toolbar",
        "TooltipProvider",
        "KbdSequence",
        "Gallery",
    ]);
}

#[test]
fn app_dim1_keyboard_focus_activation_and_focus_ring() {
    let source = r#"@fret(1)
import {
    AppTokens, Button, Checkbox, IconButton, PasswordInput, RadioGroup, SegmentedControl,
    Switch, Tabs, Toggle, light,
} from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state checked: Bool? = false
    state switched: Bool = false
    state toggled: Bool = false
    state clicked: Int = 0
    state submits: Int = 0
    state password: Secret<String> = "s3cr3t"
    state radio: RowKey? = 1u64
    state tab: RowKey? = 1u64
    state seg: RowKey? = 1u64
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        row(gap: 8dp, align_y: .center) {
            Button(label: "Save action") { on activate => set clicked = clicked + 1 }
            IconButton(icon: $Icons.settings, a11y_label: "Open settings")
            Toggle(label: "Pin item", checked <=> toggled)
        }
        Checkbox(label: "Enable sync", checked <=> checked)
        Switch(label: "Auto backup", checked <=> switched)
        PasswordInput(
            value <=> password,
            label: "Passphrase",
            allow_reveal: true,
            show_submit: true,
            submit_label: "Unlock",
        ) {
            on submit => set submits = submits + 1
        }
        RadioGroup(
            label: "Mode",
            selected <=> radio,
            items: [{ id: 1u64, label: "Fast" }, { id: 2u64, label: "Accurate" }],
        )
        SegmentedControl(
            label: "View",
            selected <=> seg,
            items: [{ id: 1u64, label: "List" }, { id: 2u64, label: "Grid" }],
        )
        Tabs(
            label: "Sections",
            selected <=> tab,
            items: [{ id: 1u64, label: "General" }, { id: 2u64, label: "Security" }],
        )
        text(f"Clicks: {clicked} Submits: {submits}", key: "clicks")
    }
}
"#;
    let viewport = [560, 560];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let backdrop = ui.tree.style(ui.root()).unwrap().background;

    let save = find_button(&ui, "Save action");
    assert_interactive_owner(
        &ui,
        save,
        SemanticsRole::Button,
        Some("Save action"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "app Button owner",
    );
    assert_tab_focus_ring(&mut ui, save, viewport, backdrop, "app Button");
    press_key_up(&mut ui, KeyCode::Enter);
    required_text(&ui, "Clicks: 1 Submits: 0");

    let icon_btn = find_button(&ui, "Open settings");
    assert_interactive_owner(
        &ui,
        icon_btn,
        SemanticsRole::Button,
        Some("Open settings"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "app IconButton owner",
    );
    assert_tab_focus_ring(&mut ui, icon_btn, viewport, backdrop, "app IconButton");

    let toggle = find_button(&ui, "Pin item");
    assert_tab_focus_ring(&mut ui, toggle, viewport, backdrop, "app Toggle");
    press_key_up(&mut ui, KeyCode::Space);
    assert!(ui.tree.pseudo_state(toggle).contains(PseudoState::CHECKED));

    let checkbox = only(
        &ui,
        Finder::Label("Enable sync").and(Finder::Role(SemanticsRole::CheckBox)),
    );
    assert_interactive_owner(
        &ui,
        checkbox,
        SemanticsRole::CheckBox,
        Some("Enable sync"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "app Checkbox owner",
    );
    assert_tab_focus_ring(&mut ui, checkbox, viewport, backdrop, "app Checkbox");
    press_key_up(&mut ui, KeyCode::Space);
    assert!(
        ui.tree
            .pseudo_state(checkbox)
            .contains(PseudoState::CHECKED)
    );

    let switch = only(
        &ui,
        Finder::Label("Auto backup").and(Finder::Role(SemanticsRole::Switch)),
    );
    assert_interactive_owner(
        &ui,
        switch,
        SemanticsRole::Switch,
        Some("Auto backup"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "app Switch owner",
    );
    assert_tab_focus_ring(&mut ui, switch, viewport, backdrop, "app Switch");
    press_key_up(&mut ui, KeyCode::Space);
    assert!(ui.tree.pseudo_state(switch).contains(PseudoState::CHECKED));

    // P1-1 + P2-16: PasswordInput editor (secret suppresses EDIT_TEXT), reveal toggle, and submit.
    let pw_input = keyed(&ui, "password_input");
    assert!(
        ui.tree
            .semantic_flags(pw_input)
            .contains(SemanticsFlags::SECRET),
        "PasswordInput editor must carry SemanticsFlags::SECRET"
    );
    assert_interactive_owner(
        &ui,
        pw_input,
        SemanticsRole::TextInput,
        Some("Passphrase"),
        SemanticsActions::FOCUS | SemanticsActions::BLUR,
        "app PasswordInput editor",
    );
    assert_tab_focus_ring(&mut ui, pw_input, viewport, backdrop, "app PasswordInput");
    let pw_reveal = keyed(&ui, "password_reveal");
    assert_interactive_owner(
        &ui,
        pw_reveal,
        SemanticsRole::Button,
        Some("Show password"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "app PasswordInput reveal toggle",
    );
    assert_tab_focus_ring(
        &mut ui,
        pw_reveal,
        viewport,
        backdrop,
        "app PasswordInput reveal",
    );
    let pw_submit = find_button(&ui, "Unlock");
    assert_tab_focus_ring(
        &mut ui,
        pw_submit,
        viewport,
        backdrop,
        "app PasswordInput submit",
    );
    press_key_up(&mut ui, KeyCode::Enter);
    required_text(&ui, "Clicks: 1 Submits: 1");

    let fast = only(
        &ui,
        Finder::Label("Fast").and(Finder::Role(SemanticsRole::RadioButton)),
    );
    assert_tab_focus_ring(&mut ui, fast, viewport, backdrop, "app RadioGroup");
    press_key_up(&mut ui, KeyCode::Arrow(NavDirection::Right));
    let accurate = only(
        &ui,
        Finder::Label("Accurate").and(Finder::Role(SemanticsRole::RadioButton)),
    );
    assert!(
        ui.tree
            .pseudo_state(accurate)
            .contains(PseudoState::CHECKED)
    );

    let general = only(
        &ui,
        Finder::Label("General").and(Finder::Role(SemanticsRole::Tab)),
    );
    assert_interactive_owner(
        &ui,
        general,
        SemanticsRole::Tab,
        Some("General"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "app Tab owner",
    );
    assert_tab_focus_ring(&mut ui, general, viewport, backdrop, "app Tabs");
    press_key_up(&mut ui, KeyCode::Arrow(NavDirection::Right));
    let security = only(
        &ui,
        Finder::Label("Security").and(Finder::Role(SemanticsRole::Tab)),
    );
    assert!(
        ui.tree
            .pseudo_state(security)
            .contains(PseudoState::SELECTED)
    );
}

#[test]
fn app_dim2_pointer_hover_pressed_and_disabled_transitions() {
    let source = r#"@fret(1)
import {
    AppTokens, Button, Checkbox, HoldButton, IconButton, Switch, Toggle, light,
} from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

action fired(String)

export component Scene() {
    state tog_on: Bool = false
    state tog_off: Bool = false
    state chk_on: Bool? = false
    state chk_off: Bool? = false
    state sw_on: Bool = false
    state sw_off: Bool = false
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        row(gap: 8dp) {
            Button(label: "Solid active", variant: .Solid) { on activate => emit fired("Solid active") }
            Button(label: "Solid disabled", variant: .Solid, disabled: true) { on activate => emit fired("Solid disabled") }
        }
        row(gap: 8dp) {
            Button(label: "Outline active", variant: .Outline) { on activate => emit fired("Outline active") }
            Button(label: "Outline disabled", variant: .Outline, disabled: true) { on activate => emit fired("Outline disabled") }
        }
        row(gap: 8dp) {
            IconButton(icon: $Icons.settings, a11y_label: "Icon active") { on activate => emit fired("Icon active") }
            IconButton(icon: $Icons.settings, a11y_label: "Icon disabled", disabled: true) { on activate => emit fired("Icon disabled") }
        }
        row(gap: 8dp) {
            Toggle(label: "Toggle active", checked: tog_on) {
                on change(v) => { set tog_on = v; emit fired("Toggle active") }
            }
            Toggle(label: "Toggle disabled", checked: tog_off, disabled: true) {
                on change(v) => { set tog_off = v; emit fired("Toggle disabled") }
            }
        }
        row(gap: 8dp) {
            Checkbox(label: "Check active", checked: chk_on) {
                on change(v) => { set chk_on = v; emit fired("Check active") }
            }
            Checkbox(label: "Check disabled", checked: chk_off, disabled: true) {
                on change(v) => { set chk_off = v; emit fired("Check disabled") }
            }
        }
        row(gap: 8dp) {
            Switch(label: "Switch active", checked: sw_on) {
                on change(v) => { set sw_on = v; emit fired("Switch active") }
            }
            Switch(label: "Switch disabled", checked: sw_off, disabled: true) {
                on change(v) => { set sw_off = v; emit fired("Switch disabled") }
            }
        }
        row(gap: 8dp) {
            HoldButton(label: "Hold active", hold_ms: 400) { on activate => emit fired("Hold active") }
            HoldButton(label: "Hold disabled", hold_ms: 400, disabled: true) { on activate => emit fired("Hold disabled") }
        }
    }
}
"#;
    // P2-15: Run under normal motion (`reduced_motion(false)`), testing target-scoped paint
    // changes on frame 1 + post-release, enabled vs disabled action emission, and real hold confirm.
    let mut ui = SceneBuilder::new(source, [480, 440])
        .reduced_motion(false)
        .mount();
    for (enabled, disabled, role, hold_ms) in [
        (
            "Solid active",
            "Solid disabled",
            SemanticsRole::Button,
            None,
        ),
        (
            "Outline active",
            "Outline disabled",
            SemanticsRole::Button,
            None,
        ),
        ("Icon active", "Icon disabled", SemanticsRole::Button, None),
        (
            "Toggle active",
            "Toggle disabled",
            SemanticsRole::Button,
            None,
        ),
        (
            "Check active",
            "Check disabled",
            SemanticsRole::CheckBox,
            None,
        ),
        (
            "Switch active",
            "Switch disabled",
            SemanticsRole::Switch,
            None,
        ),
        (
            "Hold active",
            "Hold disabled",
            SemanticsRole::Button,
            Some(400),
        ),
    ] {
        let on = only(&ui, Finder::Label(enabled).and(Finder::Role(role)));
        let off = only(&ui, Finder::Label(disabled).and(Finder::Role(role)));
        assert_hover_press_disabled_actions(
            &mut ui,
            on,
            off,
            ("fired", Some(enabled)),
            hold_ms,
            enabled,
        );
    }
}

#[test]
fn app_dim3_all_four_official_themes_have_clean_layout_and_contrast() {
    let mut backgrounds = Vec::<(&str, Color)>::new();
    CraftMatrix::new(&[MatrixCase::new([760, 1200])])
        .layout(LayoutCheck::Clean)
        .run_with_setup(
            &[
                ("light", false),
                ("dark", false),
                ("pine_light", false),
                ("high_contrast", true),
            ],
            |theme, _| {
                format!(
                    r#"@fret(1)
import {{
    Alert, AppTokens, Avatar, Badge, Breadcrumb, Button, Card, Checkbox,
    EmptyState, Input, Kbd, Meter, Pagination, PasswordInput, ProgressBar, RadioGroup,
    SegmentedControl, Switch, Tabs, Tag, Toggle, {theme},
}} from "@fret_ui/app"

export component Scene() {{
    state name: String = "Workspace"
    state password: Secret<String> = "abc123"
    state page: Int = 2
    col(key: "themed_root", w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body)
        @theme(apply: {theme}) {{
        Breadcrumb(items: [{{ id: 1u64, label: "Home" }}, {{ id: 2u64, label: "Settings" }}])
        row(gap: 8dp, align_y: .center) {{
            Button(label: "Save", variant: .Solid)
            Button(label: "Cancel", variant: .Outline)
            Toggle(label: "Pinned", checked: true)
            Badge(label: "Beta", tone: .Info)
            Tag(label: "Release")
            Kbd(label: "Ctrl+S")
            Avatar(label: "Fret", initials: "FR")
        }}
        Card(title: "Storage", description: "Local cache status") {{
            ProgressBar(label: "Indexing", value: 64)
            Meter(label: "Quota", value: 42, max: 100)
        }}
        Alert(title: "Ready", description: "All checks completed.", tone: .Success)
        row(gap: 12dp, align_y: .center) {{
            Checkbox(label: "Notifications", checked: true)
            Switch(label: "Sync", checked: true)
            RadioGroup(label: "Quality", selected: 1u64, items: [{{ id: 1u64, label: "Draft" }}, {{ id: 2u64, label: "Final" }}])
        }}
        Input(label: "Project", value <=> name)
        PasswordInput(label: "Passphrase", value <=> password, allow_reveal: true)
        SegmentedControl(label: "Range", selected: 1u64, items: [{{ id: 1u64, label: "Day" }}, {{ id: 2u64, label: "Week" }}])
        Tabs(label: "Views", selected: 1u64, items: [{{ id: 1u64, label: "Overview", content: "Overview panel" }}, {{ id: 2u64, label: "Logs", content: "Logs panel" }}])
        Pagination(page <=> page, page_count: 5)
        EmptyState(title: "No warnings", description: "Everything looks healthy.")
    }}
}}
"#
                )
            },
            |&hc, _, scene| scene.high_contrast(hc),
            |&hc, case, mut ui, ctx| {
                // P2-24: Assert explicit contrast verdicts (resolving any NeedsReview via CPU pixel
                // sampling) on every key targeted label across all 4 themes!
                assert_drawlist_text_contrast_with_required(
                    &mut ui,
                    case.viewport,
                    ctx,
                    hc,
                    16.0,
                    &[
                        "Save",
                        "Cancel",
                        "Pinned",
                        "Beta",
                        "Release",
                        "Storage",
                        "Ready",
                        "Notifications",
                        "Sync",
                        "Project",
                        "Passphrase",
                        "Overview",
                        "No warnings",
                    ],
                );
                assert_interactive_a11y_roles_and_names(&ui, ctx);
                assert_interactive_owner(
                    &ui,
                    keyed(&ui, "password_input"),
                    SemanticsRole::TextInput,
                    Some("Passphrase"),
                    SemanticsActions::FOCUS | SemanticsActions::BLUR,
                    ctx,
                );
                assert_interactive_owner(
                    &ui,
                    only(
                        &ui,
                        Finder::Label("Project").and(Finder::Role(SemanticsRole::TextInput)),
                    ),
                    SemanticsRole::TextInput,
                    Some("Project"),
                    SemanticsActions::EDIT_TEXT | SemanticsActions::FOCUS,
                    ctx,
                );
                backgrounds.push((
                    if ctx.starts_with("light") {
                        "light"
                    } else if ctx.starts_with("dark") {
                        "dark"
                    } else if ctx.starts_with("pine_light") {
                        "pine_light"
                    } else {
                        "high_contrast"
                    },
                    ui.tree.style(keyed(&ui, "themed_root")).unwrap().background,
                ));
            },
        );
    assert_ne!(backgrounds[0].1, backgrounds[1].1);
    assert_ne!(backgrounds[0].1, backgrounds[2].1);
    assert_ne!(backgrounds[1].1, backgrounds[3].1);
}

#[test]
fn app_dim4_all_three_density_tiers_scale_monotonically() {
    let source = r#"@fret(1)
import { AppTokens, Button, IconButton, Input, Select, Tabs, DENSITY } from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state text_val: String = "Alpha"
    state picked: String? = "PNG"
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: DENSITY) {
        row(gap: 8dp, align_y: .center) {
            Button(label: "Confirm")
            IconButton(icon: $Icons.settings, a11y_label: "Settings")
        }
        Input(label: "Title", value <=> text_val)
        Select(label: "Format", items: ["PNG", "WebP"], value <=> picked)
        Tabs(label: "Pane", selected: 1u64, items: [{ id: 1u64, label: "First", content: "Pane A" }, { id: 2u64, label: "Second", content: "Pane B" }])
    }
}
"#;
    let mut heights = Vec::new();
    for density in ["compact", "regular", "comfortable"] {
        let mut ui = SceneBuilder::new(&source.replace("DENSITY", density), [480, 420]).mount();
        assert_clean_at(&mut ui, [480, 420], 1.0, &format!("app density {density}"));
        let btn_h = required_bounds(&ui, find_button(&ui, "Confirm")).height;
        let icon_h = required_bounds(&ui, find_button(&ui, "Settings")).height;
        let tab_h = required_bounds(
            &ui,
            only(
                &ui,
                Finder::Label("First").and(Finder::Role(SemanticsRole::Tab)),
            ),
        )
        .height;
        assert!(btn_h > 0.0 && icon_h > 0.0 && tab_h > 0.0);
        heights.push((density, btn_h, icon_h, tab_h));
    }
    assert!(
        heights[0].1 < heights[1].1 && heights[1].1 < heights[2].1,
        "App button heights must increase strictly across densities: {heights:?}"
    );
    assert!(
        heights[0].2 < heights[1].2 && heights[1].2 < heights[2].2,
        "App icon button heights must increase strictly across densities: {heights:?}"
    );
    assert!(
        heights[0].3 <= heights[1].3 && heights[1].3 <= heights[2].3,
        "App tab heights must be monotonic across densities: {heights:?}"
    );
}

#[test]
fn app_dim5_text_scaling_1x_and_2x_zero_clip_and_zero_overlap() {
    let source = r#"@fret(1)
import {
    AppTokens, Badge, Button, Checkbox, DataTable, Field, Input, Pagination, PasswordInput,
    ProgressBar, SearchInput, Stepper, Switch, Tabs, light,
} from "@fret_ui/app"

export component Scene() {
    state query: String = "Find"
    state title: String = "Design spec"
    state password: Secret<String> = "abc"
    state page: Int = 2
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body)
        @theme(apply: light) {
        row(gap: 8dp, align_y: .center) {
            Button(label: "Publish")
            Badge(label: "Ready", tone: .Success)
        }
        Field(label: "Document") { Input(value <=> title) }
        PasswordInput(label: "Passphrase", value <=> password, allow_reveal: true)
        SearchInput(query <=> query, match_count: 4)
        row(gap: 12dp) {
            Checkbox(label: "Archive", checked: true)
            Switch(label: "Notify", checked: true)
        }
        ProgressBar(label: "Upload", value: 72)
        Tabs(label: "Tabs", selected: 1u64, items: [{ id: 1u64, label: "Details", content: "Tab details" }, { id: 2u64, label: "History", content: "Tab history" }])
        Stepper(current: 1u64, steps: [{ id: 1u64, label: "Draft" }, { id: 2u64, label: "Review" }])
        Pagination(page <=> page, page_count: 4)
        DataTable(
            columns: [{ id: 1u64, label: "Name" }, { id: 2u64, label: "State" }],
            rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Report.pdf" }, { id: 2u64, label: "Synced" }] }],
        )
    }
}
"#;
    let viewport = [640, 1480];
    let mut normal = SceneBuilder::new(source, viewport).font_scale(1.0).mount();
    let mut scaled = SceneBuilder::new(source, viewport).font_scale(2.0).mount();
    // P1-2: Enforce ZERO `TextTruncation` anomalies at BOTH 1.0x and 2.0x text scale!
    assert_clean_at(&mut normal, viewport, 1.0, "app 1.0x text scale");
    assert_clean_at(&mut scaled, viewport, 2.0, "app 2.0x text scale");
    assert_interactive_a11y_roles_and_names(&scaled, "app 2.0x text scale");

    let n_pub = required_bounds(&normal, required_text(&normal, "Publish"));
    let s_pub = required_bounds(&scaled, required_text(&scaled, "Publish"));
    assert!(s_pub.height > n_pub.height * 1.4, "{n_pub:?} vs {s_pub:?}");

    let det = required_bounds(
        &scaled,
        only(
            &scaled,
            Finder::Label("Details").and(Finder::Role(SemanticsRole::Tab)),
        ),
    );
    let hist = required_bounds(
        &scaled,
        only(
            &scaled,
            Finder::Label("History").and(Finder::Role(SemanticsRole::Tab)),
        ),
    );
    assert!(
        !rects_overlap(det, hist, 0.5),
        "2.0x tabs overlapped: {det:?} vs {hist:?}"
    );
}

#[test]
fn app_dim6_ltr_and_rtl_mirroring_preserves_ltr_islands() {
    let heading_title = "Narrow card heading wrapping across lines";
    let heading_desc = "Secondary description line confirming logical start edge alignment";
    let source = format!(
        r#"@fret(1)
import {{
    AppTokens, Breadcrumb, Button, CardFrame, PinInput, Tabs, light,
}} from "@fret_ui/app"

export component Scene() {{
    state pin: String = "1234"
    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {{
        Breadcrumb(items: [{{ id: 1u64, label: "Root" }}, {{ id: 2u64, label: "Branch" }}])
        row(gap: 12dp) {{
            Button(label: "Leading")
            Button(label: "Trailing")
        }}
        Tabs(label: "Nav", selected: 1u64, items: [{{ id: 1u64, label: "Alpha" }}, {{ id: 2u64, label: "Beta" }}])
        PinInput(value <=> pin, length: 4)
        CardFrame(
            key: "narrow_card_frame",
            w: 210dp,
            title: "{heading_title}",
            description: "{heading_desc}",
            show_footer: false,
        ) {{
            text("Body item")
        }}
    }}
}}
"#
    );
    let mut ltr = SceneBuilder::new(&source, [560, 620])
        .direction(Direction::Ltr)
        .mount();
    let mut rtl = SceneBuilder::new(&source, [560, 620])
        .direction(Direction::Rtl)
        .mount();

    // Horizontal action row and tabs mirror in RTL.
    assert!(
        required_bounds(&ltr, find_button(&ltr, "Leading")).x
            < required_bounds(&ltr, find_button(&ltr, "Trailing")).x
    );
    assert!(
        required_bounds(&rtl, find_button(&rtl, "Leading")).x
            > required_bounds(&rtl, find_button(&rtl, "Trailing")).x
    );
    assert!(
        required_bounds(&ltr, required_text(&ltr, "Alpha")).x
            < required_bounds(&ltr, required_text(&ltr, "Beta")).x
    );
    assert!(
        required_bounds(&rtl, required_text(&rtl, "Alpha")).x
            > required_bounds(&rtl, required_text(&rtl, "Beta")).x
    );

    // Physical .ltr island: PinInput digits stay left-to-right ("1" before "4") even in RTL!
    assert!(
        required_bounds(&rtl, required_text(&rtl, "1")).x
            < required_bounds(&rtl, required_text(&rtl, "4")).x,
        "PinInput digits must stay physically LTR inside RTL surfaces"
    );

    // P2-23: Paired narrow LTR and RTL multiline CardFrame FrameHeading regression checking
    // actual wrapped glyph line alignment against each side's logical start edge!
    for caption in [heading_title, heading_desc] {
        let ltr_node = required_text(&ltr, caption);
        let ltr_box = required_bounds(&ltr, ltr_node);
        let ltr_ink = measure_text_node_ink(&mut ltr, ltr_node, true, "CardFrame LTR multiline");
        assert!(
            ltr_ink.lines.len() >= 2,
            "LTR CardFrame {caption:?} should wrap onto >=2 lines, got {:?}",
            ltr_ink.lines
        );
        for &(y, line_min_x, line_max_x) in &ltr_ink.lines {
            let start_gap = (line_min_x - ltr_box.x).abs();
            let end_gap = (ltr_box.x + ltr_box.width - line_max_x).max(0.0);
            assert!(
                start_gap <= 4.0,
                "LTR CardFrame {caption:?} line y={y:.1} drifted from logical start (left) edge: start_gap={start_gap:.2}, end_gap={end_gap:.2}, box={ltr_box:?}"
            );
        }

        let rtl_node = required_text(&rtl, caption);
        let rtl_box = required_bounds(&rtl, rtl_node);
        let rtl_ink = measure_text_node_ink(&mut rtl, rtl_node, true, "CardFrame RTL multiline");
        assert!(
            rtl_ink.lines.len() >= 2,
            "RTL CardFrame {caption:?} should wrap onto >=2 lines, got {:?}",
            rtl_ink.lines
        );
        for &(y, line_min_x, line_max_x) in &rtl_ink.lines {
            let start_gap = (rtl_box.x + rtl_box.width - line_max_x).abs();
            let end_gap = (line_min_x - rtl_box.x).max(0.0);
            assert!(
                start_gap <= 4.0,
                "RTL CardFrame {caption:?} line y={y:.1} drifted from logical start (right) edge: start_gap={start_gap:.2}, end_gap={end_gap:.2}, box={rtl_box:?}"
            );
        }
    }
}

#[test]
fn app_dim7_a11y_and_live_locale_switching_en_fr_de_and_ar_rtl() {
    let source = r#"@fret(1)
import {
    AppTokens, Dialog, FileDropzone, Form, Pagination, PasswordInput, SearchInput, light,
} from "@fret_ui/app"

export component Scene() {
    state page: Int = 2
    state password: Secret<String> = "abc"
    col(key: "app_l10n_root", w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        SearchInput(match_count: 3)
        PasswordInput(value <=> password, allow_reveal: true)
        Form(show_submit: true, show_reset: true)
        FileDropzone(show_browse: true)
        Pagination(page <=> page, page_count: 3)
        Dialog(open: true, presentation: .Embedded, show_cancel: true, show_confirm: true)
    }
}
"#;
    assert_locale_catalog_key_parity("@fret_ui/app");
    // P2-17: Compile real in-memory Arabic (`ar.ftl`) catalog alongside `en`/`fr`/`de`
    // so live same-mount `en -> fr -> de -> ar` switching updates target components' own copy,
    // accessible names, and RTL direction on the exact same mount!
    let mut ui = mount_with_arabic_catalogs(
        source,
        &[(
            "@fret_ui/app",
            &[
                ("fret-ui-app-submit", "إرسال"),
                ("fret-ui-app-reset", "إعادة تعيين"),
                ("fret-ui-app-cancel", "إلغاء"),
                ("fret-ui-app-dialog-save", "حفظ التغييرات"),
                ("fret-ui-app-password", "كلمة المرور"),
                ("fret-ui-app-password-show", "إظهار كلمة المرور"),
                ("fret-ui-app-search", "بحث"),
                ("fret-ui-app-previous", "السابق"),
                ("fret-ui-app-next", "التالي"),
                ("fret-ui-app-dialog-title", "تفاصيل"),
            ],
        )],
        [720, 880],
    );
    for (locale, expected) in [
        (
            "en",
            ["Submit", "Reset", "Cancel", "Save changes", "Password"],
        ),
        (
            "fr",
            [
                "Envoyer",
                "Réinitialiser",
                "Annuler",
                "Enregistrer les modifications",
                "Mot de passe",
            ],
        ),
        (
            "de",
            [
                "Absenden",
                "Zurücksetzen",
                "Abbrechen",
                "Änderungen speichern",
                "Passwort",
            ],
        ),
    ] {
        switch_locale(&mut ui, locale, Direction::Ltr);
        assert_interactive_a11y_roles_and_names(&ui, &format!("app locale {locale}"));
        for label in expected {
            assert_text_present(&ui, label, &format!("app locale {locale}"));
        }
        if locale != "en" {
            assert_no_plain_text(
                &ui,
                &[
                    "Submit",
                    "Reset",
                    "Cancel",
                    "Save changes",
                    "Previous",
                    "Next",
                    "Password",
                ],
                &format!("app locale {locale}"),
            );
        }
    }

    // Record LTR button order before switching live to Arabic RTL on the SAME mount.
    let de_cancel_x = required_bounds(&ui, find_button(&ui, "Abbrechen")).x;
    let de_confirm_x = required_bounds(&ui, find_button(&ui, "Änderungen speichern")).x;
    assert!(
        de_cancel_x < de_confirm_x,
        "expected Cancel left of Confirm in LTR: {de_cancel_x} vs {de_confirm_x}"
    );

    // P2-17: Live same-mount `en -> fr -> de -> ar` Arabic switching via compiled in-memory ar.ftl!
    switch_locale(&mut ui, "ar", Direction::Rtl);
    assert_interactive_a11y_roles_and_names(&ui, "app live arabic rtl");
    for ar_label in [
        "إرسال",
        "إعادة تعيين",
        "إلغاء",
        "حفظ التغييرات",
        "كلمة المرور",
    ] {
        assert_text_present(&ui, ar_label, "app live arabic rtl");
    }
    assert_no_plain_text(
        &ui,
        &[
            "Submit",
            "Reset",
            "Cancel",
            "Save changes",
            "Password",
            "Absenden",
            "Abbrechen",
            "Passwort",
        ],
        "app live arabic rtl",
    );

    // Verify target components' own accessible names AND RTL direction updated live on SAME mount!
    let ar_cancel = find_button(&ui, "إلغاء");
    let ar_confirm = find_button(&ui, "حفظ التغييرات");
    assert_eq!(
        resolve_accessible_name(&ui, ar_cancel).as_deref(),
        Some("إلغاء")
    );
    assert_eq!(
        resolve_accessible_name(&ui, ar_confirm).as_deref(),
        Some("حفظ التغييرات")
    );
    assert_eq!(
        resolve_accessible_name(&ui, keyed(&ui, "password_input")).as_deref(),
        Some("كلمة المرور")
    );
    assert_eq!(
        ui.tree
            .resolved_layout_direction(keyed(&ui, "app_l10n_root")),
        Direction::Rtl
    );
    assert!(
        required_bounds(&ui, ar_cancel).x > required_bounds(&ui, ar_confirm).x,
        "Dialog footer buttons must mirror in live Arabic RTL switch"
    );
}
