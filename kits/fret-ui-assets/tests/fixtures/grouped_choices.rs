use std::time::Duration;

use fret_core::{InputEvent, KeyCode, layout::Direction, semantics::SemanticsRole};
use fret_data::DataStore;
use fret_test::{Finder, FretTester};

use crate::craft_harness::{SceneBuilder, key_down, only};

pub const SIZE: [u32; 2] = [688, 520];

const SOURCE: &str = r#"@fret(1)
import { AppTokens, ChoiceGroupSection, Combobox, Select, light, dark, high_contrast } from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

extern show_formats: Bool?
extern show_projects: Bool?
action create_project(String) = "project.create"

const formats: List<ChoiceGroupSection> = [
    { id: 1u64, heading: "Documents", items: [
        { id: 10u64, label: "PDF", icon: $Icons.file, description: "Portable document" },
        { id: 11u64, label: "Markdown", icon: $Icons.edit, description: "Plain text source" },
    ] },
    { id: 2u64, heading: "Images", items: [
        { id: 20u64, label: "PNG", icon: $Icons.file, description: "Lossless image" },
    ] },
]

const projects: List<ChoiceGroupSection> = [
    { id: 3u64, heading: "Personal", items: [
        { id: 30u64, label: "Design notebook", icon: $Icons.file, description: "Drafts and sketches" },
    ] },
    { id: 4u64, heading: "Team", items: [
        { id: 40u64, label: "Birch Studio", icon: $Icons.folder_open, description: "Design system" },
        { id: 41u64, label: "Silver Birch", icon: $Icons.folder, description: "Client workspace" },
    ] },
    { id: 5u64, heading: "Shared", items: [
        { id: 50u64, label: "Birch Archive", icon: $Icons.copy, description: "Reference library" },
    ] },
]

export component Scene() {
    state format: RowKey? = 10u64
    state project: RowKey? = null
    row(w: 100vw, h: 100vh, pad: 32dp, gap: 32dp, align_y: .start,
        bg: $AppTokens.surface.base, color: $AppTokens.text.primary, text_style: $AppTokens.font.body)
        @theme(apply: THEME) {
        Select(w: 272dp, label: "Export format", groups: formats, value <=> format,
            open <=> show_formats, max_popup_height: 310)
        Combobox(w: 272dp, label: "Project", placeholder: "Choose a project", search_label: "Filter projects",
            groups: projects, value <=> project, creatable: true, results_height: 310 TEMPLATE) {
            on create(query) => emit create_project(query)
        }
    }
}
"#;

#[track_caller]
pub fn mount(theme: &str, direction: Direction, scale: f32) -> FretTester {
    let mut store = DataStore::new();
    let show_formats = store.path("show_formats");
    let show_projects = store.path("show_projects");
    assert!(store.set(show_formats, false.into()));
    assert!(store.set(show_projects, false.into()));
    let mut ui = SceneBuilder::new(
        &SOURCE
            .replace("THEME", theme)
            .replace("TEMPLATE", ", open <=> show_projects"),
        SIZE,
    )
    .store(store)
    .direction(direction)
    .font_scale(scale)
    .high_contrast(theme == "high_contrast")
    .mount();
    assert!(ui.store.set(show_projects, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    let editor = only(
        &ui,
        Finder::Label("Filter projects").and(Finder::Role(SemanticsRole::ComboBox)),
    );
    ui.dispatch(InputEvent::TextCommit("bir".into()));
    ui.pump(Duration::ZERO).unwrap();
    key_down(&mut ui, KeyCode::End);
    ui.pump(Duration::ZERO).unwrap();
    let create = only(
        &ui,
        Finder::Label(r#"Create "bir""#).and(Finder::Role(SemanticsRole::Option)),
    );
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(
        ui.tree.semantic_node(editor).unwrap().active_descendant,
        Some(create)
    );
    assert!(ui.store.set(show_formats, true.into()));
    ui.pump(Duration::from_millis(120)).unwrap();
    let caption = ui.tree.children(create)[1];
    assert_eq!(ui.base.part_owner(caption).unwrap().part.0, "create_label");
    assert_eq!(
        ui.tree.text_content(caption).unwrap().as_str(),
        r#"Create "bir""#
    );
    let style = ui.tree.style(create).unwrap();
    if theme == "high_contrast" {
        let marker = style.border_inline_colors[0].expect("active start marker");
        assert_eq!(style.border_inline_widths[0], Some(2.0));
        assert!(
            marker.a > 0.0 && crate::craft_harness::color_contrast(marker, style.background) >= 3.0,
            "{theme}: the active option needs a visible start marker"
        );
        assert!(
            crate::craft_harness::color_contrast(style.border_color, style.background) >= 3.0,
            "{theme}: the active option needs a visible outline"
        );
    } else {
        assert_eq!(style.border_width, 0.0);
        assert!(style.border_inline_widths[0].is_none_or(|w| w == 0.0));
    }
    assert!(
        style.background.a > 0.0
            && crate::craft_harness::color_contrast(style.text_color, style.background) >= 4.5,
        "{theme}: the active option needs a filled highlight with readable text contrast"
    );

    for (label, position) in [
        ("Documents", "first"),
        ("Images", "subsequent"),
        ("Team", "first"),
        ("Shared", "subsequent"),
    ] {
        let group = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Group)),
        );
        assert_eq!(
            ui.tree.state_attr(group, "data-group-position"),
            Some(position)
        );
        let separator = ui.tree.children(group)[0];
        assert_eq!(ui.tree.is_painted(separator), position == "subsequent");
    }
    assert!(
        ui.find_all(&Finder::Label("Personal").and(Finder::Role(SemanticsRole::Group)))
            .is_empty()
    );
    for (label, description, matched) in [
        ("PDF", "Portable document", false),
        ("Birch Studio", "Design system", true),
    ] {
        let option = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Option)),
        );
        assert_eq!(
            ui.tree
                .semantic_node(option)
                .unwrap()
                .description
                .as_deref(),
            Some(description)
        );
        let [icon, copy, check] = ui.tree.children(option) else {
            panic!("missing row content: {label}")
        };
        let [caption, detail] = ui.tree.children(*copy) else {
            panic!("missing text: {label}")
        };
        let bounds = |node| crate::craft_harness::required_bounds(&ui, node);
        let (row, icon, caption, detail, check) = (
            bounds(option),
            bounds(*icon),
            bounds(*caption),
            bounds(*detail),
            bounds(*check),
        );
        assert!(caption.y + caption.height <= detail.y + 0.5);
        assert!(row.y <= caption.y && detail.y + detail.height <= row.y + row.height + 0.5);
        for adornment in [icon, check] {
            assert!(
                (adornment.y + adornment.height * 0.5 - (row.y + row.height * 0.5)).abs() < 1.0
            );
        }
        assert_eq!(
            ui.tree.state_attr(option, "data-match-graphemes"),
            matched.then_some("0:3")
        );
    }
    ui
}

cpu_only! {
    #[test]
    fn grouped_choice_rows_fit_and_preserve_contrast() {
        use crate::craft_harness::{assert_drawlist_text_contrast_with_required, assert_layout_clean};
        for (theme, direction, scale) in [
            ("light", Direction::Ltr, 1.0),
            ("dark", Direction::Ltr, 1.0),
            ("high_contrast", Direction::Ltr, 1.0),
            ("light", Direction::Rtl, 2.0),
        ] {
            let mut ui = mount(theme, direction, scale);
            assert_layout_clean(&mut ui, SIZE, 1.0, theme);
            if direction == Direction::Rtl {
                crate::craft_harness::capture_fixture(&mut ui, "grouped-choices-rtl-2x.png");
            }
            assert_drawlist_text_contrast_with_required(
                &mut ui, SIZE, theme, theme == "high_contrast", scale * 16.0,
                &["Documents", "Portable document", "Team", "Design system", r#"Create "bir""#],
            );
        }
    }

    #[test]
    fn public_combobox_forwards_localized_create_and_retains_the_unaccepted_query() {
        use fret_core::{ChangeSource, UiAction, text::TextContent};
        let source = SOURCE.replace("THEME", "light").replace("TEMPLATE", r#", create_label_template: "Ajouter « {query} »""#);
        let mut ui = SceneBuilder::new(&source, SIZE).mount();
        ui.click(&Finder::Label("Project").and(Finder::Role(SemanticsRole::ComboBox)), true).unwrap();
        let editor = ui.tree.focused().unwrap();
        ui.dispatch(InputEvent::TextCommit("  bir  ".into()));
        ui.pump(Duration::ZERO).unwrap();
        let create = Finder::Label("Ajouter « bir »").and(Finder::Role(SemanticsRole::Option));
        key_down(&mut ui, KeyCode::End);
        for source in [ChangeSource::Keyboard, ChangeSource::Mouse] {
            if source == ChangeSource::Keyboard {
                key_down(&mut ui, KeyCode::Enter);
            } else {
                ui.click(&create, true).unwrap();
            }
            ui.pump(Duration::ZERO).unwrap();
            assert!(matches!(ui.take_output().actions.as_slice(),
                [UiAction::Trigger { action, payload: Some(payload), source_kind, .. }]
                if ui.store.action_interner().resolve(*action) == Some("project.create")
                    && payload.as_str() == Some("bir") && *source_kind == source));
            assert_eq!(ui.tree.focused(), Some(editor));
            assert!(matches!(ui.tree.text_content(editor), Some(TextContent::Plain("  bir  "))));
        }
    }
}
