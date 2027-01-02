use std::time::Duration;

use fret_base::WriteOutcome;
use fret_core::{
    EditMode, EditPhase, InputEvent, KeyCode, NavDirection, PointerButton, PointerId, PseudoState,
    SeatId, ShortcutPlatform,
    layout::{Direction, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::{DataStore, UiAction, UiValue, patch::MountOptions};
use fret_test::{Finder, FretTester, golden::CpuGoldenRenderer};

use crate::{
    app_shell::{SIZE, mount},
    craft_harness::{
        assert_drawlist_text_contrast_with_required, assert_layout_clean, contrast_ratio, key_down,
        keyed, only, pixel_luminance, rects_overlap, required_bounds,
    },
    package_fixtures,
};

#[test]
fn sidebar_retains_focus_and_the_host_width_through_rail_mode() {
    for (direction, grow) in [
        (Direction::Ltr, NavDirection::Right),
        (Direction::Rtl, NavDirection::Left),
    ] {
        let mut ui = mount("light", direction, 1.0, false, ShortcutPlatform::Control);
        let root = ui.root();
        let sidebar = keyed(&ui, "app_sidebar_navigation");
        let resize = Finder::Role(SemanticsRole::Splitter).and(Finder::Label("Resize sidebar"));
        let divider = only(&ui, &resize);
        let item = Finder::Role(SemanticsRole::Button).and(Finder::Label("Themes"));
        let target = only(&ui, &item);
        let occupant = ui.tree.occupant_id(target).unwrap();
        let width = ui.store.path("preferred_width");
        let rail = ui.store.path("rail");
        assert_eq!(
            required_bounds(&ui, sidebar).width,
            204.0,
            "splitter range {:?}",
            ui.tree.semantic_node(divider).unwrap().numeric,
        );
        assert!(
            ui.tree
                .navigate_focus_for_seat(root, SeatId::PRIMARY, divider)
        );
        key_down(&mut ui, KeyCode::Arrow(grow));
        ui.pump(Duration::ZERO).unwrap();
        let [begin, commit] = ui.take_output().into_actions().try_into().unwrap();
        let expected: UiValue = 212.0.into();
        let initial: UiValue = 204.0.into();
        assert!(matches!(&begin, UiAction::SetPath {
            path, mode: EditMode::Absolute(value), phase: EditPhase::Begin, ..
        } if *path == width && *value == initial));
        assert!(matches!(&commit, UiAction::SetPath {
            path, mode: EditMode::Absolute(value), phase: EditPhase::Commit, ..
        } if *path == width && *value == expected));
        assert_eq!(ui.store.get(width), Some(&204.0.into()));
        assert!(ui.store.set(width, expected.clone()));
        let revision = ui.store.revision(width).unwrap();
        assert!(ui.acknowledge_base_write(
            &commit,
            WriteOutcome::Accepted {
                canonical: expected.clone(),
                revision,
            }
        ));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(required_bounds(&ui, sidebar).width, 212.0);
        assert!(
            ui.tree
                .navigate_focus_for_seat(root, SeatId::PRIMARY, target)
        );

        assert!(ui.store.set(rail, true.into()));
        ui.pump(Duration::ZERO).unwrap();
        assert!(occupant.is_live_in(&ui.tree));
        assert_eq!(only(&ui, &item), target);
        assert_eq!(ui.tree.focused(), Some(target));
        assert_eq!(required_bounds(&ui, sidebar).width, 48.0);
        assert!(ui.find_all(&resize).is_empty());
        assert_eq!(ui.store.get(width), Some(&expected));
        ui.pump(Duration::from_millis(600)).unwrap();
        assert_eq!(ui.tree.focused(), Some(target));
        let tooltip = Finder::Role(SemanticsRole::Tooltip).and(Finder::Label("Themes"));
        let hint = only(&ui, tooltip);
        assert!(required_bounds(&ui, hint).width > 0.0);

        assert!(ui.store.set(rail, false.into()));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(required_bounds(&ui, sidebar).width, 212.0);
        assert_eq!(only(&ui, &item), target);
        assert_eq!(ui.tree.focused(), Some(target));
        key_down(&mut ui, KeyCode::Enter);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(
            ui.tree
                .semantic_node(target)
                .unwrap()
                .properties
                .unwrap()
                .current,
            Some(fret_core::semantics::AriaCurrent::Page),
        );
    }
}

#[test]
fn resizable_shell_keeps_hairlines_readable_and_panes_disjoint() {
    for (theme, direction, scale) in [
        ("light", Direction::Ltr, 1.0),
        ("dark", Direction::Ltr, 1.0),
        ("high_contrast", Direction::Ltr, 1.0),
        ("light", Direction::Rtl, 1.0),
        ("dark", Direction::Rtl, 2.0),
    ] {
        for collapsed in [false, true] {
            let mut ui = mount(
                theme,
                direction,
                scale,
                collapsed,
                ShortcutPlatform::Control,
            );
            assert_layout_clean(&mut ui, SIZE, 1.0, "project shell");
            if direction == Direction::Ltr && matches!(theme, "dark" | "high_contrast") {
                assert_drawlist_text_contrast_with_required(
                    &mut ui,
                    SIZE,
                    "project shell",
                    theme == "high_contrast",
                    16.0,
                    &[
                        "Project files",
                        "Files",
                        "Preview",
                        "Details",
                        "Release notes",
                        "Notes",
                    ],
                );
            }
            let panes =
                ["files", "preview", "details"].map(|key| required_bounds(&ui, keyed(&ui, key)));
            assert!(
                panes
                    .windows(2)
                    .all(|pair| !rects_overlap(pair[0], pair[1], 0.01))
            );
            let handle = only(
                &ui,
                Finder::Role(SemanticsRole::Splitter).and(Finder::Label("Resize Files")),
            );
            assert_eq!(
                ui.tree.semantic_node(handle).unwrap().controls,
                [keyed(&ui, "files")]
            );
            let bounds = required_bounds(&ui, handle);
            assert_eq!(bounds.width, 1.0);

            if theme == "high_contrast" {
                ui.pump(Duration::ZERO).unwrap();
                let mut renderer = CpuGoldenRenderer::default();
                let sample_y = (bounds.y + 6.0) as u32;
                let sample_x = bounds.x.round() as u32;
                let mut sample = |ui: &fret_test::FretTester| {
                    let image = renderer.capture(ui).unwrap().into_image();
                    [sample_x - 3, sample_x, sample_x + 3]
                        .map(|x| image.pixel(x, sample_y).unwrap())
                };
                let [left, divider, right] = sample(&ui);
                let divider_luminance = pixel_luminance(divider);
                for side in [left, right] {
                    assert!(contrast_ratio(divider_luminance, pixel_luminance(side)) >= 3.0);
                }
                key_down(&mut ui, KeyCode::Tab);
                assert!(
                    ui.tree
                        .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, handle)
                );
                ui.pump(Duration::ZERO).unwrap();
                assert!(
                    ui.tree
                        .pseudo_state(handle)
                        .contains(PseudoState::FOCUS_VISIBLE)
                );
                assert_ne!(sample(&ui)[1], divider);
            }
        }
    }
}

#[test]
fn adaptive_shell_retains_focus_and_clean_layout_across_five_viewports() {
    let uri = "@fret_ui/stories/src/app/adaptive_shell.fret";
    let mut ui = FretTester::mount_with_options(
        package_fixtures::load(uri),
        "Story",
        (390.0, 844.0),
        package_fixtures::standard_tags(),
        DataStore::new(),
        MountOptions::default(),
    )
    .unwrap_or_else(|error| panic!("{uri}: {error}"));
    ui.pump_until_settled().unwrap();

    let note_finder = Finder::Role(SemanticsRole::TextInput).and(Finder::Label("Shift log note"));
    let input = only(&ui, &note_finder);
    let occupant = ui.tree.occupant_id(input).unwrap();
    assert!(
        ui.tree
            .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, input)
    );
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(input));

    for (width, height) in [
        (390u32, 844u32),
        (768, 1024),
        (1024, 768),
        (1280, 800),
        (1920, 1080),
        (390, 844),
    ] {
        ui.set_viewport(ViewportMetrics::new([width as f32, height as f32]));
        ui.pump_until_settled().unwrap();
        assert!(
            occupant.is_live_in(&ui.tree),
            "Shift log note input was recreated at {width}x{height}"
        );
        assert_eq!(
            only(&ui, &note_finder),
            input,
            "Shift log note NodeId drifted at {width}x{height}"
        );
        assert_eq!(
            ui.tree.focused(),
            Some(input),
            "Shift log note lost focus at {width}x{height}"
        );
        assert_layout_clean(&mut ui, [width, height], 1.0, "adaptive shell");
    }
}

#[test]
fn workspace_tabs_middle_click_closes_closable_tab_and_keeps_pinned_tab() {
    let uri = "@fret_ui/stories/src/app/workspace_tabs.fret";
    let mut ui = FretTester::mount_with_options(
        package_fixtures::load(uri),
        "Story",
        (1120.0, 760.0),
        package_fixtures::standard_tags(),
        DataStore::new(),
        MountOptions::default(),
    )
    .unwrap_or_else(|error| panic!("{uri}: {error}"));
    ui.pump_until_settled().unwrap();
    assert_layout_clean(&mut ui, [1120, 760], 1.0, "workspace tabs");

    let tab_finder = Finder::Role(SemanticsRole::Tab);
    let initial_tabs = ui.find_all(&tab_finder).len();
    assert!(initial_tabs >= 4, "expected workspace tabs in story");

    let preview_finder = Finder::Role(SemanticsRole::Tab).and(Finder::Label("light.fret"));
    let preview_tab = only(&ui, &preview_finder);
    let bounds = required_bounds(&ui, preview_tab);
    let center = [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ];
    ui.dispatch(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: center,
        delta: [0.0, 0.0],
    });
    ui.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: center,
        button: PointerButton::Middle,
    });
    ui.dispatch(InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: center,
        button: PointerButton::Middle,
    });
    ui.pump_until_settled().unwrap();

    assert!(
        ui.find_all(&preview_finder).is_empty(),
        "middle-clicking closable workspace tab should close it"
    );
    assert_eq!(ui.find_all(&tab_finder).len(), initial_tabs - 1);
}
