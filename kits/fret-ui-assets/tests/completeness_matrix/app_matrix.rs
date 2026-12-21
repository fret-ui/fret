//! 7-Dimension Official Component Completeness Matrix for `@fret_ui/app`.

use std::time::Duration;

use fret_core::{
    KeyCode, PseudoState, input::NavDirection, layout::Direction, semantics::SemanticsRole,
};
use fret_render::Color;
use fret_test::Finder;

use super::catalogs::{APP_AUXILIARY_COMPONENTS, APP_EXERCISED_COMPONENTS};
use super::{
    assert_bidirectional_catalog, assert_clean_at, assert_hover_press_disabled,
    assert_interactive_a11y_roles_and_names, assert_locale_catalog_key_parity,
    assert_no_plain_text, assert_tab_focus_ring, assert_text_present, find_button, press_key_up,
    switch_locale,
};
use crate::craft_harness::{
    CraftMatrix, LayoutCheck, MatrixCase, SceneBuilder, only, rects_overlap, required_bounds,
    required_text,
};

#[test]
fn app_bidirectional_exported_catalog_is_complete() {
    assert_bidirectional_catalog(
        "fret-ui-app",
        APP_EXERCISED_COMPONENTS,
        APP_AUXILIARY_COMPONENTS,
    );
}

#[test]
fn app_dim1_keyboard_focus_activation_and_focus_ring() {
    let source = r#"@fret(1)
import {
    AppTokens, Button, Checkbox, IconButton, RadioGroup, SegmentedControl,
    Switch, Tabs, Toggle, light,
} from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state checked: Bool? = false
    state switched: Bool = false
    state toggled: Bool = false
    state clicked: Int = 0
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
        text(f"Clicks: {clicked}", key: "clicks")
    }
}
"#;
    let viewport = [520, 440];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let backdrop = ui.tree.style(ui.root()).unwrap().background;

    let save = find_button(&ui, "Save action");
    assert_tab_focus_ring(&mut ui, save, viewport, backdrop, "app Button");
    press_key_up(&mut ui, KeyCode::Enter);
    required_text(&ui, "Clicks: 1");

    let icon_btn = find_button(&ui, "Open settings");
    assert_tab_focus_ring(&mut ui, icon_btn, viewport, backdrop, "app IconButton");

    let toggle = find_button(&ui, "Pin item");
    assert_tab_focus_ring(&mut ui, toggle, viewport, backdrop, "app Toggle");
    press_key_up(&mut ui, KeyCode::Space);
    assert!(ui.tree.pseudo_state(toggle).contains(PseudoState::CHECKED));

    let checkbox = only(
        &ui,
        Finder::Label("Enable sync").and(Finder::Role(SemanticsRole::CheckBox)),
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
    assert_tab_focus_ring(&mut ui, switch, viewport, backdrop, "app Switch");
    press_key_up(&mut ui, KeyCode::Space);
    assert!(ui.tree.pseudo_state(switch).contains(PseudoState::CHECKED));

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
import { AppTokens, Button, Checkbox, IconButton, Switch, Toggle, light } from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        row(gap: 8dp) {
            Button(label: "Solid active", variant: .Solid)
            Button(label: "Solid disabled", variant: .Solid, disabled: true)
        }
        row(gap: 8dp) {
            Button(label: "Outline active", variant: .Outline)
            Button(label: "Outline disabled", variant: .Outline, disabled: true)
        }
        row(gap: 8dp) {
            IconButton(icon: $Icons.settings, a11y_label: "Icon active")
            IconButton(icon: $Icons.settings, a11y_label: "Icon disabled", disabled: true)
        }
        row(gap: 8dp) {
            Toggle(label: "Toggle active")
            Toggle(label: "Toggle disabled", disabled: true)
        }
        row(gap: 8dp) {
            Checkbox(label: "Check active")
            Checkbox(label: "Check disabled", disabled: true)
        }
        row(gap: 8dp) {
            Switch(label: "Switch active")
            Switch(label: "Switch disabled", disabled: true)
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [480, 360]).mount();
    for (enabled, disabled, role) in [
        ("Solid active", "Solid disabled", SemanticsRole::Button),
        ("Outline active", "Outline disabled", SemanticsRole::Button),
        ("Icon active", "Icon disabled", SemanticsRole::Button),
        ("Toggle active", "Toggle disabled", SemanticsRole::Button),
        ("Check active", "Check disabled", SemanticsRole::CheckBox),
        ("Switch active", "Switch disabled", SemanticsRole::Switch),
    ] {
        let on = only(&ui, Finder::Label(enabled).and(Finder::Role(role)));
        let off = only(&ui, Finder::Label(disabled).and(Finder::Role(role)));
        assert_hover_press_disabled(&mut ui, on, off, enabled);
    }
}

#[test]
fn app_dim3_all_four_official_themes_have_clean_layout_and_contrast() {
    let mut backgrounds = Vec::<(&str, Color)>::new();
    CraftMatrix::new(&[MatrixCase::new([760, 1080])])
        .layout(LayoutCheck::Clean)
        .text_contrast()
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
    EmptyState, Input, Kbd, Meter, Pagination, ProgressBar, RadioGroup,
    SegmentedControl, Switch, Tabs, Tag, Toggle, {theme},
}} from "@fret_ui/app"

export component Scene() {{
    state name: String = "Workspace"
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
            |_, _, ui, ctx| {
                assert_interactive_a11y_roles_and_names(&ui, ctx);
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
                    ui.tree
                        .style(crate::craft_harness::keyed(&ui, "themed_root"))
                        .unwrap()
                        .background,
                ));
            },
        );
    // Light, Dark, Pine Light, and High Contrast must resolve distinct surface themes.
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
    AppTokens, Badge, Button, Checkbox, DataTable, Field, Input, Pagination,
    ProgressBar, SearchInput, Stepper, Switch, Tabs, light,
} from "@fret_ui/app"

export component Scene() {
    state query: String = "Find"
    state title: String = "Design spec"
    state page: Int = 2
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body)
        @theme(apply: light) {
        row(gap: 8dp, align_y: .center) {
            Button(label: "Publish")
            Badge(label: "Ready", tone: .Success)
        }
        Field(label: "Document") { Input(value <=> title) }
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
    let viewport = [560, 1280];
    let normal = SceneBuilder::new(source, viewport).font_scale(1.0).mount();
    let mut scaled = SceneBuilder::new(source, viewport).font_scale(2.0).mount();
    assert_clean_at(&mut scaled, viewport, 2.0, "app 2.0x text scale");
    assert_interactive_a11y_roles_and_names(&scaled, "app 2.0x text scale");

    // Verify key captions grew at 2.0x and neighboring buttons do not overlap.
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
    let source = r#"@fret(1)
import {
    AppTokens, Breadcrumb, Button, PinInput, Tabs, light,
} from "@fret_ui/app"

export component Scene() {
    state pin: String = "1234"
    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Breadcrumb(items: [{ id: 1u64, label: "Root" }, { id: 2u64, label: "Branch" }])
        row(gap: 12dp) {
            Button(label: "Leading")
            Button(label: "Trailing")
        }
        Tabs(label: "Nav", selected: 1u64, items: [{ id: 1u64, label: "Alpha" }, { id: 2u64, label: "Beta" }])
        PinInput(value <=> pin, length: 4)
    }
}
"#;
    let ltr = SceneBuilder::new(source, [560, 420])
        .direction(Direction::Ltr)
        .mount();
    let rtl = SceneBuilder::new(source, [560, 420])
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
}

#[test]
fn app_dim7_a11y_and_live_locale_switching_en_fr_de_and_expanded_rtl() {
    let source = r#"@fret(1)
import {
    AppTokens, Dialog, FileDropzone, Form, Pagination, SearchInput, light,
} from "@fret_ui/app"

export component Scene() {
    state page: Int = 2
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        SearchInput(match_count: 3)
        Form(show_submit: true, show_reset: true)
        FileDropzone(show_browse: true)
        Pagination(page <=> page, page_count: 3)
        Dialog(open: true, presentation: .Embedded, show_cancel: true, show_confirm: true)
    }
}
"#;
    assert_locale_catalog_key_parity("@fret_ui/app");
    let mut ui = SceneBuilder::new(source, [680, 760]).mount();
    for (locale, expected) in [
        ("en", ["Submit", "Reset", "Cancel", "Save changes"]),
        (
            "fr",
            [
                "Envoyer",
                "Réinitialiser",
                "Annuler",
                "Enregistrer les modifications",
            ],
        ),
        (
            "de",
            [
                "Absenden",
                "Zurücksetzen",
                "Abbrechen",
                "Änderungen speichern",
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
                ],
                &format!("app locale {locale}"),
            );
        }
    }

    // Expanded RTL pseudo-locale check via runtime extern string (satisfies E101 Trojan Source guard).
    let pseudo = fret_data::i18n::PseudoLocalizer::transform("Submit changes", Direction::Rtl);
    let rtl_scene = r#"@fret(1)
import { AppTokens, Button, Dialog, light } from "@fret_ui/app"
extern pseudo_label: String
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Button(label: pseudo_label)
        Dialog(open: true, presentation: .Embedded, show_cancel: true, show_confirm: true, confirm_label: pseudo_label)
    }
}
"#;
    let mut store = fret_data::DataStore::new();
    let key = store.path("pseudo_label");
    let _ = store.set(key, pseudo.clone().into());
    let mut rtl_ui = SceneBuilder::new(rtl_scene, [640, 420])
        .direction(Direction::Rtl)
        .store(store)
        .mount();
    rtl_ui.pump(Duration::ZERO).unwrap();
    assert_clean_at(&mut rtl_ui, [640, 420], 1.0, "app expanded rtl pseudo");
    assert_interactive_a11y_roles_and_names(&rtl_ui, "app expanded rtl pseudo");
    assert_text_present(&rtl_ui, &pseudo, "app expanded rtl pseudo");
}
