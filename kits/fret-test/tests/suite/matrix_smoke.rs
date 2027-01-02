#![cfg(feature = "surface-audit")]

use fret_base::TreeRow;
use fret_core::{EditPhase, SeatId, UiAction, WakeDemand, WakeReason};
use fret_data::{DataStore, patch::CustomTagSpec};
use fret_render::Color;
use fret_test::matrix::{
    Locator, MatrixConfig, MatrixRunner, MatrixSession, MemoryFixtureAssets, Modality, OracleMask,
    Perturbation, SkinFixture, SkinVariant, StepError, StepOracles,
    drivers::MultiSeatDriver,
    suites::{app, game, studio},
};

#[test]
fn continuous_wake_fails_with_the_matrix_coordinates() {
    let fixture = SkinFixture::new(
        SkinVariant::MinimalAlt,
        "main.fret",
        "Main",
        (160.0, 120.0),
        MemoryFixtureAssets::new(&[(
            "main.fret",
            "@fret(1)\nexport component Main() { frame() }\n",
        )]),
        &[],
    );
    let runner = MatrixRunner::new(
        MatrixConfig::default().with_oracles(
            StepOracles::default()
                .with_mask(OracleMask::QUIESCENCE)
                .with_frame_budget(2),
        ),
    );
    let failure = runner
        .run("wake leak", &[fixture], |session| {
            session.step_and_audit("register continuous work", |ui| {
                ui.tree.acquire_wake_lease(
                    ui.root(),
                    None,
                    WakeReason::ExternalFrameRequest,
                    WakeDemand::ContinuousFrame,
                );
                Ok(())
            })
        })
        .unwrap_err();
    assert_eq!(failure.case(), "wake leak");
    assert_eq!(failure.skin(), SkinVariant::MinimalAlt);
    assert_eq!(failure.modality(), Modality::Mouse);
    assert_eq!(failure.perturbation(), Perturbation::Baseline);
    assert_eq!(failure.step_index(), 1);
    assert_eq!(failure.step(), "register continuous work");
    let message = failure.to_string();
    for detail in [
        "wake leak",
        "MinimalAlt",
        "Mouse",
        "Baseline",
        "register continuous work",
        "ContinuousFrame",
        "2 frames",
    ] {
        assert!(message.contains(detail), "missing {detail:?} in {message}");
    }
}

use crate::package_fixtures::{APP_MANIFEST, packages};

const SURFACE: &str = "src/main.fret";
const REVISION: &str = "src/revision.fret";
const ORIGINAL: &str = "@fret(1)\nexport skin MatrixSurfaceSkin { bg: #224466 }\n";
const UPDATED: &str = "@fret(1)\nexport skin MatrixSurfaceSkin { bg: #552288 }\n";
const RELOAD: &[(&str, &str)] = &[(REVISION, UPDATED)];
const SURFACE_LOCATOR: (&str, Locator<'_>) = ("fixture.surface", Locator::Key("matrix-surface"));
const SIZE: (f32, f32) = (600.0, 420.0);
const PREFERENCES: &[Perturbation] = &[
    Perturbation::Baseline,
    Perturbation::Rtl,
    Perturbation::HighContrast,
    Perturbation::ReducedMotion,
    Perturbation::TextScale2x,
    Perturbation::WindowBlur,
    Perturbation::MidGestureHotReload,
];

const OFFICIAL_APP: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

import { light } from "@fret_ui/app/themes"

import "@fret_ui/app/core" as dialogs

import "@fret_ui/app/core" as choices

import "@fret_ui/app/core" as toggles

export component Main() {
    state selected: String? = "atlas"
    state dialog_open: Bool = false
    state select_open: Bool? = false
    state enabled: Bool = false
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        dialogs::Dialog(open <=> dialog_open, title: "Settings")
        choices::Select::<String>(label: "Project", items: ["atlas", "birch"], value <=> selected, open <=> select_open)
        toggles::Toggle(checked <=> enabled, label: "Grid")
    }
}
"#;

const APP_FILES: &[(&str, &str)] = &[
    ("fret.toml", APP_MANIFEST),
    (SURFACE, OFFICIAL_APP),
    (REVISION, ORIGINAL),
];

const OFFICIAL_LOCATORS: &[(&str, Locator<'_>)] = &[
    SURFACE_LOCATOR,
    (
        "dialog.trigger",
        Locator::Part {
            owner_key: "dialog",
            part: "trigger",
        },
    ),
    (
        "dialog.panel",
        Locator::Part {
            owner_key: "dialog",
            part: "content",
        },
    ),
    ("dialog.close", Locator::Key("dialog_close")),
    (
        "collection.trigger",
        Locator::Part {
            owner_key: "select",
            part: "trigger",
        },
    ),
    (
        "collection.list",
        Locator::Part {
            owner_key: "select",
            part: "content",
        },
    ),
    (
        "collection.first",
        Locator::ItemPart {
            owner_key: "select",
            part: "option",
            item_key: "atlas",
        },
    ),
    (
        "collection.second",
        Locator::ItemPart {
            owner_key: "select",
            part: "option",
            item_key: "birch",
        },
    ),
    ("toggle.trigger", part("toggle", "trigger")),
];

const VENDOR_APP: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

export component Sheet() {
    dialog &controller() {
        col() {
            button(key: "show-sheet", a11y_label: "Open", w: 100px, h: 34px) @wire(headless::Dialog::Trigger) as part trigger
        }
        vendor_frame(key: "sheet", role: .dialog, a11y_label: "Settings", w: 260px, h: 112px, pad: 12px) @wire(headless::Dialog::Content) as part content {
            col() {
                text("Settings")
                button(key: "leave-sheet", autofocus: true, a11y_label: "Done", w: 80px, h: 32px) @wire(headless::Dialog::Close) as part close
            }
        }
    }
}

export component Picker() {
    state picked: String? = "atlas"
    select(value <=> picked) {
        frame(key: "show-picker", a11y_label: "Project", w: 140px, h: 34px) @wire(headless::Select::Trigger) as part trigger {
            text("Project")
        }
        vendor_frame(key: "picker-list", w: 140px) @wire(headless::Select::Content) as part content {
            col() {
                frame(item_key: "atlas", key: "tile-alpha", a11y_label: "Atlas", h: 34px) @wire(headless::Select::Option) as part option {
                    text("Atlas")
                }
                frame(item_key: "birch", key: "tile-beta", a11y_label: "Birch", h: 34px) @wire(headless::Select::Option) as part option {
                    text("Birch")
                }
            }
        }
    }
}

export component Latch() {
    state pressed: Bool = false
    toggle(value <=> pressed) {
        vendor_frame(key: "latch", a11y_label: "Grid", w: 88px, h: 34px) @wire(headless::Toggle::Trigger) as part trigger {
            text("Grid")
        }
    }
}

export component Main() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        Sheet()
        Picker()
        Latch()
    }
}
"#;

const VENDOR_LOCATORS: &[(&str, Locator<'_>)] = &[
    SURFACE_LOCATOR,
    ("dialog.trigger", Locator::Key("show-sheet")),
    ("dialog.panel", Locator::Key("sheet")),
    ("dialog.close", Locator::Key("leave-sheet")),
    ("collection.trigger", Locator::Key("show-picker")),
    ("collection.list", Locator::Key("picker-list")),
    ("collection.first", Locator::Key("tile-alpha")),
    ("collection.second", Locator::Key("tile-beta")),
    ("toggle.trigger", Locator::Key("latch")),
];
const VENDOR_TAGS: &[CustomTagSpec] = &[CustomTagSpec::new("vendor_frame", &[])];

#[test]
fn prepared_reload_validates_the_live_mount_tags_in_either_order() {
    let fixture = SkinFixture::new(
        SkinVariant::RenamedThirdParty,
        "main.fret",
        "Main",
        SIZE,
        MemoryFixtureAssets::new(&[(
            "main.fret",
            "@fret(1)\nexport component Main() { frame() }\n",
        )]),
        &[],
    )
    .with_custom_tags(VENDOR_TAGS)
    .with_reload(&[(
        "main.fret",
        "@fret(1)\nexport component Main() { vendor_frame() }\n",
    )]);
    let runner = MatrixRunner::new(
        MatrixConfig::default()
            .with_modalities(&[Modality::Mouse])
            .with_perturbations(&[Perturbation::MidGestureHotReload])
            .with_oracles(StepOracles::default().with_mask(OracleMask::NONE)),
    );
    for order in [[false, true], [true, false]] {
        let mut skins = [fixture.prepare()];
        for remove_vendor in order {
            let result = runner.run_prepared("live tags", &mut skins, |session| {
                if remove_vendor {
                    session.step_and_audit("remove vendor tag", |ui| {
                        let original = ui.mounted().unwrap().module().unwrap().documents().clone();
                        *ui = fret_test::FretTester::mount(
                            original,
                            "Main",
                            SIZE,
                            fret_base::CONTROL_TAGS,
                        )?;
                        Ok(())
                    })?;
                }
                session.interrupt()
            });
            if remove_vendor {
                let failure = result.unwrap_err();
                assert_eq!(failure.step(), "reload fixture");
                assert!(
                    matches!(failure.source(), StepError::Contract(message)
                    if message.starts_with("load main.fret:") && message.contains("vendor_frame")),
                    "{failure}"
                );
            } else {
                assert_eq!(result.unwrap(), 1);
            }
        }
    }
}

fn app_fixtures() -> [SkinFixture<'static>; 2] {
    [
        SkinFixture::new(
            SkinVariant::Official,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(APP_FILES).with_packages(packages()),
            OFFICIAL_LOCATORS,
        ),
        SkinFixture::new(
            SkinVariant::RenamedThirdParty,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&[(SURFACE, VENDOR_APP), (REVISION, ORIGINAL)]),
            VENDOR_LOCATORS,
        )
        .with_custom_tags(VENDOR_TAGS),
    ]
    .map(|fixture| fixture.with_reload(RELOAD))
}

const OFFICIAL_STUDIO: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

import "@fret_ui/studio" as studio

extern amount: Number?

export component Main() {
    col(w: 280px, h: 120px, key: "matrix-surface", pad: 10px, skin: MatrixSurfaceSkin) {
        studio::ScrubNumber(value <=> amount, label: "Amount", min: 0, max: 100, step: 1, drag_speed: 1)
    }
}
"#;

const VENDOR_STUDIO: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

extern amount: Number

export component Dial() {
    drag_number(value <=> amount, min: 0, max: 100, step: 1, drag_speed: 1) {
        col() {
            row() {
                vendor_frame(key: "dial-face", w: 80px, h: 32px) @wire(headless::DragNumber::Handle) as part handle {
                    text("Scrub")
                }
                text_input(key: "dial-number", a11y_label: "Amount", w: 100px, h: 32px, caret_blink_ms: 0) @wire(headless::DragNumber::Input) as part input
            }
        }
    }
}

export component Main() {
    col(w: 280px, h: 120px, key: "matrix-surface", pad: 10px, skin: MatrixSurfaceSkin) {
        Dial()
    }
}
"#;

fn amount_store() -> DataStore {
    let mut store = DataStore::new();
    let path = store.path("amount");
    let _ = store.set(path, 10.0.into());
    store
}

fn scrubber_without_caret_blink() -> String {
    let source =
        crate::package_fixtures::source("@fret_ui/studio/src/components/scrub_number.fret");
    let editor = "text_input(";
    assert!(source.contains(editor));
    source.replace(editor, "text_input(caret_blink_ms: 0,")
}

fn with_revision_check(
    session: &mut MatrixSession<'_>,
    contract: impl FnOnce(&mut MatrixSession<'_>) -> Result<(), StepError>,
) -> Result<(), StepError> {
    let surface = session.node(SURFACE_LOCATOR.0)?;
    let background = |session: &MatrixSession<'_>| {
        session
            .tester()
            .tree
            .style(surface)
            .map(|style| style.background)
    };
    let original = Color::from_srgb8(0x22, 0x44, 0x66, 0xff);
    assert_eq!(
        background(session),
        Some(original),
        "initial fixture background"
    );
    contract(session)?;
    let expected = if session.perturbation() == Perturbation::MidGestureHotReload {
        Color::from_srgb8(0x55, 0x22, 0x88, 0xff)
    } else {
        original
    };
    assert_eq!(
        session.node(SURFACE_LOCATOR.0)?,
        surface,
        "retained fixture surface"
    );
    assert_eq!(
        background(session),
        Some(expected),
        "final fixture background"
    );
    Ok(())
}

fn check_environment(session: &MatrixSession<'_>) {
    let ui = session.tester();
    let preference = |name| {
        ui.store
            .surface_environment_path(ui.tree.id(), ui.root(), name)
            .and_then(|path| ui.store.get(path))
    };
    let perturbation = session.perturbation();
    assert_eq!(
        ui.tree.root_direction().is_rtl(),
        perturbation == Perturbation::Rtl
    );
    assert_eq!(
        ui.tree.reduced_motion(),
        perturbation == Perturbation::ReducedMotion
    );
    assert_eq!(
        preference("$env.high-contrast"),
        Some(&(perturbation == Perturbation::HighContrast).into()),
    );
    let font_scale = if perturbation == Perturbation::TextScale2x {
        2.0
    } else {
        1.0
    };
    assert_eq!(preference("$env.font-scale"), Some(&font_scale.into()));
}

#[test]
fn app_contracts_run_on_both_skins() {
    let runner = MatrixRunner::new(MatrixConfig::default().with_perturbations(PREFERENCES));
    let mut fixtures = app_fixtures().map(SkinFixture::prepare);
    for (case, contract) in [
        (
            "Dialog",
            app::run_dialog_contract as fn(&mut MatrixSession<'_>) -> _,
        ),
        ("Select", app::run_collection_contract),
        ("Toggle", app::run_toggle_contract),
    ] {
        let passed = runner
            .run_prepared(case, &mut fixtures, |session| {
                check_environment(session);
                with_revision_check(session, contract)
            })
            .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(passed, fixtures.len() * 3 * PREFERENCES.len());
    }
}

#[test]
fn scrubber_contract_runs_on_both_skins_and_tracks_host_edits() {
    // The fixture parks the caret timer so this test can require a fully parked surface.
    let official = scrubber_without_caret_blink();
    let files = [
        ("fret.toml", APP_MANIFEST),
        (SURFACE, OFFICIAL_STUDIO),
        (REVISION, ORIGINAL),
        (
            "@fret_ui/studio/src/components/scrub_number.fret",
            official.as_str(),
        ),
    ];
    let official_locators = [
        SURFACE_LOCATOR,
        ("scrubber.handle", part("drag_number", "handle")),
        ("scrubber.input", part("drag_number", "input")),
    ];
    let fixtures = [
        SkinFixture::new(
            SkinVariant::Official,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&files).with_packages(packages()),
            &official_locators,
        ),
        SkinFixture::new(
            SkinVariant::RenamedThirdParty,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&[(SURFACE, VENDOR_STUDIO), (REVISION, ORIGINAL)]),
            &[
                SURFACE_LOCATOR,
                ("scrubber.handle", Locator::Key("dial-face")),
                ("scrubber.input", Locator::Key("dial-number")),
            ],
        )
        .with_custom_tags(VENDOR_TAGS),
    ]
    .map(|fixture| fixture.with_reload(RELOAD).with_store(amount_store));
    let runner = MatrixRunner::new(MatrixConfig::default().with_perturbations(PREFERENCES));
    let passed = runner
        .run("Scrubber", &fixtures, |session| {
            with_revision_check(session, studio::run_scrubber_contract)?;
            let phases: Vec<_> = session
                .output()
                .actions()
                .iter()
                .filter_map(|action| match action {
                    UiAction::SetPath { phase, .. } => Some(*phase),
                    _ => None,
                })
                .collect();
            assert_eq!(phases.last(), Some(&EditPhase::Commit));
            assert_eq!(
                phases
                    .iter()
                    .filter(|&&phase| phase == EditPhase::Commit)
                    .count(),
                1
            );
            if session.modality() == Modality::Mouse {
                assert_eq!(phases.first(), Some(&EditPhase::Begin));
                assert!(phases.contains(&EditPhase::Live));
                assert_eq!(
                    phases.contains(&EditPhase::Cancel),
                    session.perturbation() == Perturbation::WindowBlur
                );
            }
            Ok(())
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(passed, fixtures.len() * 3 * PREFERENCES.len());
}

const HUD: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

action show_map() = "matrix.show-map"

export component Main() {
    col(key: "matrix-surface", gap: 10px, skin: MatrixSurfaceSkin) {
        button &first(key: "upper", a11y_label: "Inventory", w: 100px, h: 30px) @focus(down: &next)
        button &next(key: "lower", a11y_label: "Map", w: 100px, h: 30px) @focus(up: &first) {
            on click => emit show_map()
        }
    }
}
"#;

#[test]
fn routed_gamepad_navigation_keeps_seat_focus_independent() {
    let fixture = SkinFixture::new(
        SkinVariant::MinimalAlt,
        SURFACE,
        "Main",
        SIZE,
        MemoryFixtureAssets::new(&[(SURFACE, HUD), (REVISION, ORIGINAL)]),
        &[
            SURFACE_LOCATOR,
            ("seat.first", Locator::Key("upper")),
            ("seat.next", Locator::Key("lower")),
        ],
    )
    .with_reload(RELOAD);
    let runner = MatrixRunner::new(
        MatrixConfig::default()
            .with_modalities(&[Modality::MultiSeat {
                primary: SeatId::PRIMARY,
                secondary: SeatId(7),
            }])
            .with_perturbations(PREFERENCES),
    );
    let passed = runner
        .run("Seat focus", &[fixture], |session| {
            with_revision_check(session, game::run_seat_focus_contract)?;
            let driver = MultiSeatDriver::for_session(session)?;
            driver.confirm(session, driver.secondary())?;
            let next = session.node("seat.next")?;
            let interner = session.tester().store.action_interner();
            assert!(
                matches!(
                    session.output().actions(),
                    [UiAction::Trigger { action, source, seat, .. }]
                        if *source == next && *seat == driver.secondary()
                            && interner.resolve(*action) == Some("matrix.show-map")
                ),
                "secondary seat did not publish its activation: {:?}",
                session.output().actions()
            );
            Ok(())
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(passed, PREFERENCES.len());
}

const OFFICIAL_APP_EXTRA: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

import { light } from "@fret_ui/app/themes"

import "@fret_ui/app/core" as menus

import "@fret_ui/app/core" as tabs

import "@fret_ui/app/core" as carousels

export component Main() {
    state menu_open: Bool? = false
    state active_tab: RowKey? = 1u64
    state slide_page: Int = 1
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        menus::Menu(
            open <=> menu_open,
            trigger_label: "Actions",
            items: [
                { id: 1u64, label: "Copy" },
                { id: 2u64, label: "Rename" },
            ],
        )
        tabs::Tabs(
            selected <=> active_tab,
            indicator_duration: 0,
            items: [
                { id: 1u64, label: "General", content: "General pane" },
                { id: 2u64, label: "Advanced", content: "Advanced pane" },
            ],
        )
        carousels::Carousel(page <=> slide_page, slides: [
                { id: 1u64, label: "First slide" },
                { id: 2u64, label: "Second slide" },
            ])
    }
}
"#;

const APP_EXTRA_FILES: &[(&str, &str)] = &[
    ("fret.toml", APP_MANIFEST),
    (SURFACE, OFFICIAL_APP_EXTRA),
    (REVISION, ORIGINAL),
];

const OFFICIAL_APP_EXTRA_LOCATORS: &[(&str, Locator<'_>)] = &[
    SURFACE_LOCATOR,
    ("menu.trigger", Locator::Key("menu_trigger")),
    (
        "menu.panel",
        Locator::Part {
            owner_key: "menu",
            part: "content",
        },
    ),
    (
        "menu.first",
        Locator::ItemPart {
            owner_key: "menu",
            part: "entry",
            item_key: "\0u1",
        },
    ),
    (
        "menu.second",
        Locator::ItemPart {
            owner_key: "menu",
            part: "entry",
            item_key: "\0u2",
        },
    ),
    (
        "tabs.first",
        Locator::ItemPart {
            owner_key: "tabs",
            part: "tab",
            item_key: "\0u1",
        },
    ),
    (
        "tabs.second",
        Locator::ItemPart {
            owner_key: "tabs",
            part: "tab",
            item_key: "\0u2",
        },
    ),
    (
        "tabs.panel_first",
        Locator::ItemPart {
            owner_key: "tabs",
            part: "panel",
            item_key: "\0u1",
        },
    ),
    (
        "tabs.panel_second",
        Locator::ItemPart {
            owner_key: "tabs",
            part: "panel",
            item_key: "\0u2",
        },
    ),
    ("carousel.previous", part("carousel", "previous")),
    ("carousel.next", part("carousel", "next")),
    (
        "carousel.slide_first",
        Locator::NthPart {
            owner_key: "carousel",
            part: "slide",
            index: 0,
        },
    ),
    (
        "carousel.slide_second",
        Locator::NthPart {
            owner_key: "carousel",
            part: "slide",
            index: 1,
        },
    ),
];

const VENDOR_APP_EXTRA: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

export component VendorMenu() {
    state open: Bool = false
    menu(open <=> open) {
        button(key: "v-menu-trigger", a11y_label: "Actions", w: 100px, h: 32px) @wire(headless::Menu::Trigger) as part trigger
        vendor_frame(key: "v-menu-panel", w: 160px) @wire(headless::Menu::Content) as part content {
            col() {
                menu_item(item_key: "copy", key: "v-menu-first", a11y_label: "Copy", h: 30px) @wire(headless::Menu::Entry) as part entry {
                    text("Copy")
                }
                menu_item(item_key: "rename", key: "v-menu-second", a11y_label: "Rename", h: 30px) @wire(headless::Menu::Entry) as part entry {
                    text("Rename")
                }
            }
        }
    }
}

export component VendorTabs() {
    state tab: String? = "general"
    tabs(value <=> tab, indicator_duration: 0) {
        col() {
            row(gap: 6px) @wire(headless::Tabs::Strip) as part strip {
                vendor_frame(item_key: "general", key: "v-tab-first", a11y_label: "General", w: 90px, h: 30px) @wire(headless::Tabs::Tab) as part tab {
                    text("General", selectable: false)
                }
                vendor_frame(
                    item_key: "advanced",
                    key: "v-tab-second",
                    a11y_label: "Advanced",
                    w: 90px,
                    h: 30px,
                ) @wire(headless::Tabs::Tab) as part tab {
                    text("Advanced", selectable: false)
                }
            }
            vendor_frame(item_key: "general", key: "v-panel-first") @wire(headless::Tabs::Panel) as part panel {
                text("General pane")
            }
            vendor_frame(item_key: "advanced", key: "v-panel-second") @wire(headless::Tabs::Panel) as part panel {
                text("Advanced pane")
            }
        }
    }
}

export component VendorCarousel() {
    state page: Int = 1
    carousel(page <=> page) {
        col(gap: 6px) {
            vendor_frame(key: "v-slide-first", a11y_label: "Slide one") @wire(headless::Carousel::Slide) as part slide {
                text("First")
            }
            vendor_frame(key: "v-slide-second", a11y_label: "Slide two") @wire(headless::Carousel::Slide) as part slide {
                text("Second")
            }
            row(gap: 6px) {
                button(key: "v-carousel-prev", a11y_label: "Prev", w: 64px, h: 30px) @wire(headless::Carousel::Previous) as part previous
                button(key: "v-carousel-next", a11y_label: "Next", w: 64px, h: 30px) @wire(headless::Carousel::Next) as part next
            }
        }
    }
}

export component Main() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        VendorMenu()
        VendorTabs()
        VendorCarousel()
    }
}
"#;

const VENDOR_APP_EXTRA_LOCATORS: &[(&str, Locator<'_>)] = &[
    SURFACE_LOCATOR,
    ("menu.trigger", Locator::Key("v-menu-trigger")),
    ("menu.panel", Locator::Key("v-menu-panel")),
    ("menu.first", Locator::Key("v-menu-first")),
    ("menu.second", Locator::Key("v-menu-second")),
    ("tabs.first", Locator::Key("v-tab-first")),
    ("tabs.second", Locator::Key("v-tab-second")),
    (
        "tabs.panel_first",
        Locator::ItemPart {
            owner_key: "tabs",
            part: "panel",
            item_key: "general",
        },
    ),
    (
        "tabs.panel_second",
        Locator::ItemPart {
            owner_key: "tabs",
            part: "panel",
            item_key: "advanced",
        },
    ),
    ("carousel.previous", Locator::Key("v-carousel-prev")),
    ("carousel.next", Locator::Key("v-carousel-next")),
    (
        "carousel.slide_first",
        Locator::NthPart {
            owner_key: "carousel",
            part: "slide",
            index: 0,
        },
    ),
    (
        "carousel.slide_second",
        Locator::NthPart {
            owner_key: "carousel",
            part: "slide",
            index: 1,
        },
    ),
];

#[test]
fn app_menu_tabs_and_carousel_contracts_run_on_both_skins() {
    let mut fixtures = [
        SkinFixture::new(
            SkinVariant::Official,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(APP_EXTRA_FILES).with_packages(packages()),
            OFFICIAL_APP_EXTRA_LOCATORS,
        ),
        SkinFixture::new(
            SkinVariant::RenamedThirdParty,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&[(SURFACE, VENDOR_APP_EXTRA), (REVISION, ORIGINAL)]),
            VENDOR_APP_EXTRA_LOCATORS,
        )
        .with_custom_tags(VENDOR_TAGS),
    ]
    .map(|fixture| fixture.with_reload(RELOAD).prepare());
    let runner = MatrixRunner::new(MatrixConfig::default().with_perturbations(PREFERENCES));
    for (case, contract) in [
        (
            "Menu",
            app::run_menu_contract as fn(&mut MatrixSession<'_>) -> _,
        ),
        ("Tabs", app::run_tabs_contract),
        ("Carousel", app::run_carousel_contract),
    ] {
        let passed = runner
            .run_prepared(case, &mut fixtures, |session| {
                check_environment(session);
                with_revision_check(session, contract)
            })
            .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(passed, fixtures.len() * 3 * PREFERENCES.len());
    }
}

const OFFICIAL_TREE: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

import "@fret_ui/studio" as studio

export component Main() {
    state selected: List<RowKey> = []
    col(w: 320px, h: 220px, key: "matrix-surface", pad: 10px, skin: MatrixSurfaceSkin) {
        studio::TreeOutliner(
            label: "Scene",
            selection <=> selected,
            view_height: 140px,
        )
    }
}
"#;

const VENDOR_TREE: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

export component VendorTreeRow() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    vendor_frame(w: 240px, h: 24px, focus_mode: .accessibility) as part item {
        text(label, hit: .none)
    }
}

export component Main() {
    state selected: String? = null
    col(w: 320px, h: 220px, key: "matrix-surface", pad: 10px, skin: MatrixSurfaceSkin) {
        tree_view &outline(
            key: "outline",
            w: 240px,
            h: 140px,
            row_height: 24,
            selection_mode: .single,
            row_template: "VendorTreeRow",
            value <=> selected,
        ) {
            scroll_view(w: 240px, h: 140px, focusable: false, axis: .y) {
                host_slot(key: "v-content", w: 240px) @wire(headless::TreeView::Content) as part content
            }
        }
    }
}
"#;

#[test]
fn studio_tree_view_and_relative_scrubber_contracts_run_on_both_skins() {
    let tree_files = [
        ("fret.toml", APP_MANIFEST),
        (SURFACE, OFFICIAL_TREE),
        (REVISION, ORIGINAL),
    ];
    let tree_locators: &[(&str, Locator<'_>)] = &[
        SURFACE_LOCATOR,
        ("tree.root", Locator::Key("outline")),
        (
            "tree.first",
            Locator::TreeRow {
                owner_key: "outline",
                row_key: "scene",
            },
        ),
        (
            "tree.second",
            Locator::TreeRow {
                owner_key: "outline",
                row_key: "camera",
            },
        ),
    ];
    let tree_fixtures = [
        SkinFixture::new(
            SkinVariant::Official,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&tree_files).with_packages(packages()),
            tree_locators,
        ),
        SkinFixture::new(
            SkinVariant::RenamedThirdParty,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&[(SURFACE, VENDOR_TREE), (REVISION, ORIGINAL)]),
            tree_locators,
        )
        .with_custom_tags(VENDOR_TAGS),
    ]
    .map(|fixture| fixture.with_reload(RELOAD));
    let runner = MatrixRunner::new(MatrixConfig::default().with_perturbations(PREFERENCES));
    let passed = runner
        .run("TreeView", &tree_fixtures, |session| {
            let outline = session.node("tree.root")?;
            session.step_and_audit("populate tree rows", |ui| {
                let control = ui
                    .base
                    .control(outline)
                    .ok_or_else(|| StepError::contract("missing tree_view control"))?;
                ui.base
                    .set_tree_view_rows(
                        &mut ui.tree,
                        &mut ui.store,
                        control,
                        [
                            TreeRow::new("scene", "Scene Root"),
                            TreeRow::new("camera", "Main Camera"),
                            TreeRow::new("light", "Key Light"),
                        ],
                    )
                    .map_err(|err| StepError::contract(err.to_string()))?;
                Ok(())
            })?;
            with_revision_check(session, studio::run_tree_view_contract)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(passed, tree_fixtures.len() * 3 * PREFERENCES.len());

    let official = scrubber_without_caret_blink();
    let scrub_files = [
        ("fret.toml", APP_MANIFEST),
        (SURFACE, OFFICIAL_STUDIO),
        (REVISION, ORIGINAL),
        (
            "@fret_ui/studio/src/components/scrub_number.fret",
            official.as_str(),
        ),
    ];
    let scrub_locators = [
        SURFACE_LOCATOR,
        ("scrubber.handle", part("drag_number", "handle")),
        ("scrubber.input", part("drag_number", "input")),
    ];
    let scrub_fixtures = [
        SkinFixture::new(
            SkinVariant::Official,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&scrub_files).with_packages(packages()),
            &scrub_locators,
        ),
        SkinFixture::new(
            SkinVariant::RenamedThirdParty,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&[(SURFACE, VENDOR_STUDIO), (REVISION, ORIGINAL)]),
            &[
                SURFACE_LOCATOR,
                ("scrubber.handle", Locator::Key("dial-face")),
                ("scrubber.input", Locator::Key("dial-number")),
            ],
        )
        .with_custom_tags(VENDOR_TAGS),
    ]
    .map(|fixture| fixture.with_reload(RELOAD).with_store(amount_store));
    let passed = runner
        .run("RelativeScrubber", &scrub_fixtures, |session| {
            with_revision_check(session, studio::run_relative_scrubber_contract)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(passed, scrub_fixtures.len() * 3 * PREFERENCES.len());
}

const OFFICIAL_HUD_CONTROLS: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

import "@fret_ui/hud_recipes" as transfer

import "@fret_ui/hud_recipes" as capture

import "@fret_ui/hud_recipes" as dialogue

action transferred(transfer::TransferIntent) = "matrix.transferred"

action rebound(String) = "matrix.rebound"

action tw_complete() = "matrix.tw-complete"

action tw_advance() = "matrix.tw-advance"

export component MainTransfer() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        transfer::InventoryTransfer(slots: [
                { id: 1u64, label: "Sword" },
                { id: 2u64, label: "Shield" },
            ]) {
            on transfer(payload) => emit transferred(payload)
        }
    }
}

export component MainCapture() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        capture::KeybindCapture(action_label: "Interact", binding: "Key(E)") {
            on change(next) => emit rebound(next)
        }
    }
}

export component MainTypewriter() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        dialogue::TypewriterDialog(
            speaker: "Pilot",
            line: "Systems online. Ready for launch.",
            speed: 35,
            paused: true,
            advance_label: "Continue",
        ) {
            on complete => emit tw_complete()
            on advance => emit tw_advance()
        }
    }
}
"#;

const VENDOR_HUD_CONTROLS: &str = r#"@fret(1)

import { MatrixSurfaceSkin } from "./revision.fret"

struct TransferIntent { from: RowKey; to: RowKey }
action transferred(TransferIntent) = "matrix.transferred"

action rebound(String) = "matrix.rebound"

action tw_complete() = "matrix.tw-complete"

action tw_advance() = "matrix.tw-advance"

export component MainTransfer() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        slot_transfer(key: "v-transfer") {
            on transfer(from: source, to: destination) => emit transferred({ from: source, to: destination })
            row(gap: 8px) {
                vendor_frame(item_key: 1u64, key: "v-slot-sword", w: 68px, h: 68px) @wire(headless::SlotTransfer::Slot) as part slot {
                    text("Sword", hit: .none)
                }
                vendor_frame(item_key: 2u64, key: "v-slot-shield", w: 68px, h: 68px) @wire(headless::SlotTransfer::Slot) as part slot {
                    text("Shield", hit: .none)
                }
            }
        }
    }
}

export component MainCapture() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        input_capture(key: "v-capture", value: "Key(E)") {
            on change(next) => emit rebound(next)
            vendor_frame(key: "v-capture-trigger", a11y_label: "Interact: Key(E)", w: 110px, h: 34px) @wire(headless::InputCapture::Trigger) as part trigger {
                text("Key(E)", hit: .none)
            }
        }
    }
}

export component MainTypewriter() {
    col(
        w: 100%,
        h: 100%,
        key: "matrix-surface",
        gap: 12px,
        pad: 16px,
        align_x: .start,
        skin: MatrixSurfaceSkin,
    ) {
        typewriter(
            key: "v-tw",
            text: "Systems online. Ready for launch.",
            speed: 35,
            paused: true,
            reduced_motion: $env.prefers_reduced_motion == true,
        ) {
            on complete => emit tw_complete()
            on advance => emit tw_advance()
            col(gap: 6px) {
                text("Systems online. Ready for launch.", key: "v-tw-text") @wire(headless::Typewriter::Text) as part text
                button(key: "v-tw-advance", a11y_label: "Continue", w: 100px, h: 32px) @wire(headless::Typewriter::Advance) as part advance
            }
        }
    }
}
"#;

#[test]
fn game_hud_contracts_run_on_both_skins() {
    let hud_files = [
        ("fret.toml", APP_MANIFEST),
        (SURFACE, OFFICIAL_HUD_CONTROLS),
        (REVISION, ORIGINAL),
    ];
    let official_locators: &[(&str, Locator<'_>)] = &[
        SURFACE_LOCATOR,
        ("transfer.root", Locator::Control("slot_transfer")),
        (
            "transfer.source",
            Locator::ItemPart {
                owner_key: "slot_transfer",
                part: "slot",
                item_key: "\0u1",
            },
        ),
        (
            "transfer.dest",
            Locator::ItemPart {
                owner_key: "slot_transfer",
                part: "slot",
                item_key: "\0u2",
            },
        ),
        ("capture.root", Locator::Control("input_capture")),
        (
            "capture.trigger",
            Locator::Part {
                owner_key: "input_capture",
                part: "trigger",
            },
        ),
        ("typewriter.root", Locator::Control("typewriter")),
        ("typewriter.text", part("typewriter", "text")),
        ("typewriter.advance", part("typewriter", "advance")),
    ];
    let vendor_locators: &[(&str, Locator<'_>)] = &[
        SURFACE_LOCATOR,
        ("transfer.root", Locator::Key("v-transfer")),
        ("transfer.source", Locator::Key("v-slot-sword")),
        ("transfer.dest", Locator::Key("v-slot-shield")),
        ("capture.root", Locator::Key("v-capture")),
        ("capture.trigger", Locator::Key("v-capture-trigger")),
        ("typewriter.root", Locator::Key("v-tw")),
        ("typewriter.text", Locator::Key("v-tw-text")),
        ("typewriter.advance", Locator::Key("v-tw-advance")),
    ];
    let hud_fixtures = |template: &'static str| {
        [
            SkinFixture::new(
                SkinVariant::Official,
                SURFACE,
                template,
                SIZE,
                MemoryFixtureAssets::new(&hud_files).with_packages(packages()),
                official_locators,
            ),
            SkinFixture::new(
                SkinVariant::RenamedThirdParty,
                SURFACE,
                template,
                SIZE,
                MemoryFixtureAssets::new(&[(SURFACE, VENDOR_HUD_CONTROLS), (REVISION, ORIGINAL)]),
                vendor_locators,
            )
            .with_custom_tags(VENDOR_TAGS),
        ]
        .map(|fixture| fixture.with_reload(RELOAD))
    };

    let mut fixtures = hud_fixtures("MainTransfer").map(SkinFixture::prepare);
    let game_modalities = &[
        Modality::Mouse,
        Modality::Keyboard,
        Modality::Gamepad(SeatId(2)),
    ];
    let game_runner = MatrixRunner::new(
        MatrixConfig::default()
            .with_modalities(game_modalities)
            .with_perturbations(PREFERENCES),
    );
    for (case, template, contract) in [
        (
            "SlotTransfer",
            "MainTransfer",
            game::run_slot_transfer_contract as fn(&mut MatrixSession<'_>) -> _,
        ),
        (
            "InputCapture",
            "MainCapture",
            game::run_input_capture_contract,
        ),
    ] {
        for skin in &mut fixtures {
            skin.set_template(template);
        }
        let passed = game_runner
            .run_prepared(case, &mut fixtures, |session| {
                with_revision_check(session, contract)
            })
            .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(
            passed,
            fixtures.len() * game_modalities.len() * PREFERENCES.len()
        );
    }

    let tw_runner = MatrixRunner::new(MatrixConfig::default().with_perturbations(PREFERENCES));
    for skin in &mut fixtures {
        skin.set_template("MainTypewriter");
    }
    let passed = tw_runner
        .run_prepared("Typewriter", &mut fixtures, |session| {
            with_revision_check(session, game::run_typewriter_contract)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(passed, fixtures.len() * 3 * PREFERENCES.len());
}

const STANDARD_INPUTS: &[Modality] = &[
    Modality::Mouse,
    Modality::Keyboard,
    Modality::Touch,
    Modality::AccessKit,
];
const HOVER_INPUTS: &[Modality] = &[Modality::Mouse, Modality::Keyboard, Modality::AccessKit];
const APP_THEME: &str = "@fret_ui/app/themes";
const STUDIO_THEME: &str = "@fret_ui/studio/themes";

struct OfficialSkin<'a> {
    component: &'a str,
    theme: Option<&'a str>,
    specimen: &'a str,
    parked_editor: Option<(&'a str, &'a str)>,
}

impl<'a> OfficialSkin<'a> {
    fn app(specimen: &'a str) -> Self {
        Self {
            component: "@fret_ui/app/core",
            theme: Some(APP_THEME),
            specimen,
            parked_editor: None,
        }
    }

    fn park_editor(mut self, source_uri: &'a str, editor_head: &'a str) -> Self {
        self.parked_editor = Some((source_uri, editor_head));
        self
    }
}

fn fixture_source(imports: &str, specimen: &str) -> String {
    format!(
        r#"@fret(1)
import {{ MatrixSurfaceSkin }} from "./revision.fret"
{imports}

action selected(RowKey) = "matrix.selected"
action radial_selected(String) = "matrix.radial_selected"
action submitted() = "matrix.submit"
action complete(String) = "matrix.complete"
action held() = "matrix.held"

component Specimen() {{
{specimen}
}}

export component Main() {{
    col(w: 100%, h: 100%, pad: 24px, key: "matrix-surface", skin: MatrixSurfaceSkin) {{
        Specimen()
    }}
}}
"#
    )
}

fn run_expanded_case(
    case: &str,
    official: OfficialSkin<'_>,
    minimal: &str,
    locators: &[(&str, Locator<'_>)],
    config: MatrixConfig<'_>,
    contract: fn(&mut MatrixSession<'_>) -> Result<(), StepError>,
) {
    let mut imports = format!("import \"{}\" as official\n", official.component);
    if let Some(theme) = official.theme {
        imports.push_str(&format!("import \"{theme}\"\n"));
    }
    let official_source = fixture_source(&imports, official.specimen);
    let minimal_source = fixture_source("", minimal);
    let locators: Vec<_> = std::iter::once(SURFACE_LOCATOR)
        .chain(locators.iter().copied())
        .collect();
    let mut official_files = vec![
        ("fret.toml", APP_MANIFEST),
        (SURFACE, official_source.as_str()),
        (REVISION, ORIGINAL),
    ];
    let parked_source;
    if let Some((uri, editor_head)) = official.parked_editor {
        let source = crate::package_fixtures::source(uri).replace("\r\n", "\n");
        assert_eq!(
            source.matches(editor_head).count(),
            1,
            "{uri}: {editor_head}"
        );
        parked_source = source.replace(editor_head, &format!("{editor_head} caret_blink_ms: 0,"));
        official_files.push((uri, parked_source.as_str()));
    }
    let minimal_files = [(SURFACE, minimal_source.as_str()), (REVISION, ORIGINAL)];
    let fixtures = [
        SkinFixture::new(
            SkinVariant::Official,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&official_files).with_packages(packages()),
            &locators,
        ),
        SkinFixture::new(
            SkinVariant::MinimalAlt,
            SURFACE,
            "Main",
            SIZE,
            MemoryFixtureAssets::new(&minimal_files),
            &locators,
        ),
    ]
    .map(|fixture| fixture.with_reload(RELOAD));
    let runner = MatrixRunner::new(config);
    let results = fixtures.map(|fixture| {
        runner.run(case, &[fixture], |session| {
            check_environment(session);
            with_revision_check(session, contract)
        })
    });
    let failures: Vec<_> = results
        .iter()
        .filter_map(|result| result.as_ref().err().map(ToString::to_string))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let passed: usize = results.into_iter().map(Result::unwrap).sum();
    assert_eq!(
        passed,
        fixtures.len() * config.modalities.len() * config.perturbations.len()
    );
}

fn expanded_axes(modalities: &[Modality]) -> MatrixConfig<'_> {
    MatrixConfig::default()
        .with_modalities(modalities)
        .with_perturbations(PREFERENCES)
}

const fn part(owner_key: &'static str, part: &'static str) -> Locator<'static> {
    Locator::Part { owner_key, part }
}

const fn item(
    owner_key: &'static str,
    part: &'static str,
    item_key: &'static str,
) -> Locator<'static> {
    Locator::ItemPart {
        owner_key,
        part,
        item_key,
    }
}

const fn first_part(owner_key: &'static str, part: &'static str) -> Locator<'static> {
    Locator::NthPart {
        owner_key,
        part,
        index: 0,
    }
}

#[test]
fn slider_mouse_contract_on_official_and_minimal_skins() {
    run_slider_matrix(&[Modality::Mouse]);
}

#[test]
fn slider_touch_keyboard_and_accesskit_contract_on_official_and_minimal_skins() {
    run_slider_matrix(&[Modality::Touch, Modality::Keyboard, Modality::AccessKit]);
}

fn run_slider_matrix(modalities: &[Modality]) {
    run_expanded_case(
        "Slider",
        OfficialSkin::app(
            r#"
state level: Number = 40
official::Slider(value <=> level, label: "Brightness", step: 5, w: 240px)
"#,
        ),
        r#"
state level: Number = 40
slider(w: 200px, value <=> level, min: 0, max: 100, step: 5) {
    frame(w: 200px, h: 24px) @wire(headless::Slider::Track) as part track {
        frame(w: 20px, h: 24px, a11y_label: "Brightness") @wire(headless::Slider::Thumb) as part thumb
    }
}
"#,
        &[("range.handle", first_part("slider", "thumb"))],
        expanded_axes(modalities),
        app::run_slider_contract,
    );
}

#[test]
fn split_pane_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "SplitPane",
        OfficialSkin {
            component: "@fret_ui/studio",
            theme: Some(STUDIO_THEME),

            specimen: r#"
official::SplitPanel(min_first: 40, min_second: 40, w: 288px, h: 120px) {
    fill first {
        text("Outline")
    }
    fill second {
        text("Inspector")
    }
}
"#,
            parked_editor: None,
        },
        r#"
split_pane(w: 280px, h: 120px, min_first: 40, min_second: 40) {
    col(role: .group, a11y_label: "Outline") @wire(headless::SplitPane::First) as part first {
        text("Outline")
    }
    frame(w: 12px, h: 120px, a11y_label: "Resize outline") @wire(headless::SplitPane::Handle) as part handle
    col() @wire(headless::SplitPane::Second) as part second {
        text("Inspector")
    }
}
"#,
        &[
            ("range.handle", part("split_pane", "handle")),
            ("range.first", part("split_pane", "first")),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_split_pane_contract,
    );
}

#[test]
fn scroll_area_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "ScrollArea",
        OfficialSkin::app(
            r#"
official::ScrollArea(visibility: .always, w: 220px, h: 120px) {
    frame(h: 420px) {
        text("Scrollable log")
    }
}
"#,
        ),
        r#"
scroll_area(w: 210px, h: 116px, visibility: .always) {
    scroll_view(w: 100%, h: 100%, axis: .y, focusable: false) @wire(headless::ScrollArea::Viewport) as part viewport {
        frame(h: 420px) {
            text("Scrollable log")
        }
    }
    frame(w: 12px, h: 100%) @wire(headless::ScrollArea::VerticalTrack) as part vertical_track {
        frame(w: 12px, a11y_label: "Scroll log") @wire(headless::ScrollArea::VerticalThumb) as part vertical_thumb
    }
}
"#,
        &[
            ("range.handle", part("scroll_area", "vertical_thumb")),
            ("range.viewport", part("scroll_area", "viewport")),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_scroll_area_contract,
    );
}

const fn filter_locators(tag: &'static str) -> [(&'static str, Locator<'static>); 5] {
    [
        ("filter.trigger", part(tag, "trigger")),
        ("filter.panel", part(tag, "content")),
        ("filter.editor", part(tag, "input")),
        ("filter.hidden", item(tag, "option", "\0u1")),
        ("filter.match", item(tag, "option", "\0u2")),
    ]
}

#[test]
fn combobox_contract_on_official_and_minimal_skins() {
    run_expanded_case("Combobox", OfficialSkin::app(r#"
state fruit: RowKey? = null
official::Combobox(value <=> fruit, w: 240px, items: [{ id: 1u64, label: "Apple" }, { id: 2u64, label: "Pear" }])
"#).park_editor("@fret_ui/app/src/components/combobox.fret", "skin: ComboboxSearchSkin,"), r#"
combobox() {
    col() {
        frame(w: 180px, h: 34px, a11y_label: "Choose fruit") @wire(headless::Combobox::Trigger) as part trigger
        col(w: 180px) @wire(headless::Combobox::Content) as part content {
            text_input(h: 32px, a11y_label: "Filter fruit", caret_blink_ms: 0) @wire(headless::Combobox::Input) as part input
            frame(item_key: 1u64, a11y_label: "Apple", w: .fill, h: 32px) @wire(headless::Combobox::Option) as part option {
                text("Apple", hit: .none)
            }
            frame(item_key: 2u64, a11y_label: "Pear", w: .fill, h: 32px) @wire(headless::Combobox::Option) as part option {
                text("Pear", hit: .none)
            }
        }
    }
}
"#, &filter_locators("combobox"), expanded_axes(STANDARD_INPUTS), app::run_combobox_contract);
}

#[test]
fn command_palette_contract_on_official_and_minimal_skins() {
    run_expanded_case("CommandPalette", OfficialSkin::app(r#"
state open: Bool = false
official::CommandPalette(open <=> open, items: [{ id: 1u64, label: "Apple" }, { id: 2u64, label: "Pear" }]) {
            on select(id) => { set open = false; emit selected(id) }
        }
"#).park_editor("@fret_ui/app/src/components/command_palette.fret", "text_input &editor("), r#"
state open: Bool = false
command_palette(open <=> open, authored_results: true) {
    col() {
        button(w: 140px, h: 34px, a11y_label: "Commands") @wire(headless::CommandPalette::Trigger) as part trigger
        col(w: 220px, a11y_label: "Commands") @wire(headless::CommandPalette::Content) as part content {
            text_input(h: 32px, a11y_label: "Filter commands", caret_blink_ms: 0) @wire(headless::CommandPalette::Input) as part input
            col(w: .fill) @wire(headless::CommandPalette::Results) as part results {
                button(item_key: 1u64, a11y_label: "Apple", w: .fill, h: 32px) @wire(headless::CommandPalette::Option) as part option
                button(item_key: 2u64, a11y_label: "Pear", w: .fill, h: 32px) @wire(headless::CommandPalette::Option) as part option {
                    on click => { set open = false; emit selected(2u64) }
                }
            }
        }
    }
}
"#, &filter_locators("command_palette"), expanded_axes(STANDARD_INPUTS), app::run_command_palette_contract);
}

#[test]
fn form_and_field_contract_on_official_and_minimal_skins() {
    let skin = OfficialSkin::app(
        r#"
state name: String = ""
official::Form(label: "Registration", show_submit: true) {
            on submit => emit submitted()
            official::Field(label: "Name", required: true, required_message: "Enter your name") {
                fill {
                    text_input(key: "name", w: 164px, h: 32px, value <=> name using .change, caret_blink_ms: 0)
                }
            }
        }
"#,
    );
    run_expanded_case(
        "Form/Field",
        skin,
        r#"
state name: String = ""
form(a11y_label: "Registration") {
    on submit => emit submitted()
    col(gap: 8px, align_x: .start) {
        field(required: true, required_message: "Enter your name") {
            col(align_x: .start) {
                text("Name", selectable: false) @wire(headless::Field::Label) as part label
                text_input(key: "name", w: 164px, h: 32px, value <=> name using .change, caret_blink_ms: 0) @wire(headless::Field::Input) as part input
                text("") @wire(headless::Field::Error) as part error
            }
        }
        button(a11y_label: "Submit", w: 120px, h: 32px) @wire(headless::Form::Trigger) as part trigger
    }
}
"#,
        &[
            ("form.root", Locator::Control("form")),
            ("form.editor", Locator::Key("name")),
            ("form.submit", part("form", "trigger")),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_form_contract,
    );
}

#[test]
fn accordion_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "Accordion",
        OfficialSkin::app(
            r#"
state expanded: RowKey? = null
official::Accordion(expanded <=> expanded, w: 260px, items: [
    { id: 1u64, label: "Overview", content: "Project details" },
    { id: 2u64, label: "Notes", content: "Project notes" },
])
"#,
        ),
        r#"
accordion(w: 220px) {
    col() {
        frame() @wire(headless::Accordion::Heading) as part heading {
            frame(item_key: 1u64, a11y_label: "Overview", w: 220px, h: 32px) @wire(headless::Accordion::Trigger) as part trigger
        }
        col(item_key: 1u64) @wire(headless::Accordion::Content) as part content {
            text("Project details")
        }
        frame() @wire(headless::Accordion::Heading) as part heading {
            frame(item_key: 2u64, a11y_label: "Notes", w: 220px, h: 32px) @wire(headless::Accordion::Trigger) as part trigger
        }
        col(item_key: 2u64) @wire(headless::Accordion::Content) as part content {
            text("Project notes")
        }
    }
}
"#,
        &[
            ("accordion.first", item("accordion", "trigger", "\0u1")),
            ("accordion.second", item("accordion", "trigger", "\0u2")),
            (
                "accordion.panel_first",
                item("accordion", "content", "\0u1"),
            ),
            (
                "accordion.panel_second",
                item("accordion", "content", "\0u2"),
            ),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_accordion_contract,
    );
}

#[test]
fn pin_input_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "PinInput",
        OfficialSkin::app(
            r#"
state code: String = ""
official::PinInput(value <=> code, length: 4) { on complete(next) => emit complete(next) }
"#,
        )
        .park_editor(
            "@fret_ui/app/src/components/pin_input.fret",
            r#"key: "pin_editor","#,
        ),
        r#"
pin_input(length: 4, pattern: .numeric) {
    on complete(next) => emit complete(next)
    text_input(a11y_label: "PIN", w: 144px, h: 32px, caret_blink_ms: 0) @wire(headless::PinInput::Input) as part input
    row(gap: 4px, hit: .none) {
        text("", w: 24px, h: 24px, selectable: false) @wire(headless::PinInput::Slot) as part slot
        text("", w: 24px, h: 24px, selectable: false) @wire(headless::PinInput::Slot) as part slot
        text("", w: 24px, h: 24px, selectable: false) @wire(headless::PinInput::Slot) as part slot
        text("", w: 24px, h: 24px, selectable: false) @wire(headless::PinInput::Slot) as part slot
    }
}
"#,
        &[("pin.editor", part("pin_input", "input"))],
        expanded_axes(STANDARD_INPUTS),
        app::run_pin_input_contract,
    );
}

#[test]
fn hold_button_contract_on_official_and_minimal_skins() {
    let mut config = expanded_axes(STANDARD_INPUTS);
    config.oracles.mask = config.oracles.mask.without(OracleMask::QUIESCENCE);
    run_expanded_case(
        "HoldButton",
        OfficialSkin::app(
            r#"
official::Button(label: "Confirm", hold_duration: 64ms, test_id: "hold-trigger") {
    on activate => emit held()
}
"#,
        ),
        r#"
hold_button(hold_ms: 64) {
    frame(test_id: "hold-trigger", w: 108px, h: 42px, a11y_label: "Confirm") @wire(headless::HoldButton::Trigger) as part trigger {
        on press => emit held()
    }
}
"#,
        &[("hold.trigger", Locator::TestId("hold-trigger"))],
        config,
        app::run_hold_button_contract,
    );
}

#[test]
fn menubar_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "MenuBar",
        OfficialSkin {
            component: "@fret_ui/studio",
            theme: Some(STUDIO_THEME),

            specimen: r#"
official::MenuBar(menus: [{ id: 3u64, label: "File", items: [
                { id: 1u64, label: "Open" }, { id: 2u64, label: "Save" },
            ] }])
"#,
            parked_editor: None,
        },
        r#"
menu_bar(a11y_label: "Main menu") {
    menu() @wire(headless::MenuBar::Entry) as part entry {
        frame(a11y_label: "File", w: 100px, h: 36px) @wire(headless::Menu::Trigger) as part trigger
        col(w: 144px) @wire(headless::Menu::Content) as part content {
            menu_item(item_key: 1u64, a11y_label: "Open", w: .fill, h: 30px) @wire(headless::Menu::Entry) as part entry
            menu_item(item_key: 2u64, a11y_label: "Save", w: .fill, h: 30px) @wire(headless::Menu::Entry) as part entry
        }
    }
}
"#,
        &[
            ("menu.bar", Locator::Control("menu_bar")),
            ("menu.trigger", part("menu", "trigger")),
            ("menu.panel", part("menu", "content")),
            ("menu.second", item("menu", "entry", "\0u2")),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_menu_bar_contract,
    );
}

#[test]
fn context_menu_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "ContextMenu",
        OfficialSkin::app(
            r#"
official::ContextMenu(items: [{ id: 2u64, label: "Rename" }]) {
    on select(id) => emit selected(id)
}
"#,
        ),
        r#"
context_menu() {
    button(a11y_label: "Actions", w: 112px, h: 34px) @wire(headless::ContextMenu::Trigger) as part trigger
    col(w: 132px) @wire(headless::ContextMenu::Content) as part content {
        menu_item(item_key: 2u64, a11y_label: "Rename", w: .fill, h: 34px) @wire(headless::ContextMenu::Entry) as part entry {
            on select => emit selected(2u64)
        }
    }
}
"#,
        &[
            ("menu.trigger", part("context_menu", "trigger")),
            ("menu.panel", part("context_menu", "content")),
            ("menu.second", item("context_menu", "entry", "\0u2")),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_context_menu_contract,
    );
}

#[test]
fn drawer_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "Drawer",
        OfficialSkin::app(
            r#"
state open: Bool = false
official::Drawer(open <=> open) { text("Project details") }
"#,
        ),
        r#"
drawer() {
    frame(a11y_label: "Details", w: 120px, h: 36px) @wire(headless::Drawer::Trigger) as part trigger
    col(w: 224px, h: 132px, a11y_label: "Details") @wire(headless::Drawer::Content) as part content {
        frame(h: 16px) @wire(headless::Drawer::Handle) as part handle
        text("Project details")
        frame(a11y_label: "Close", w: 100px, h: 36px) @wire(headless::Drawer::Close) as part close
    }
}
"#,
        &[
            ("dialog.trigger", part("drawer", "trigger")),
            ("dialog.panel", part("drawer", "content")),
            ("dialog.close", part("drawer", "close")),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_dialog_contract,
    );
}

#[test]
fn popover_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "Popover",
        OfficialSkin::app(
            r#"
state open: Bool = false
official::Popover(open <=> open) {
            fill footer { official::PopoverClose(label: "Close", w: 100px, h: 34px) }
        }
"#,
        ),
        r#"
popover() {
    frame(a11y_label: "Details", w: 116px, h: 34px) @wire(headless::Popover::Trigger) as part trigger
    col(w: 180px, a11y_label: "Project details") @wire(headless::Popover::Content) as part content {
        text("Project details")
        frame(a11y_label: "Close", w: 100px, h: 34px) @wire(headless::Popover::Close) as part close
    }
}
"#,
        &[
            ("overlay.trigger", part("popover", "trigger")),
            ("overlay.panel", part("popover", "content")),
            ("overlay.close", part("popover", "close")),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_popover_contract,
    );
}

const fn hover_locators(tag: &'static str) -> [(&'static str, Locator<'static>); 3] {
    [
        ("overlay.trigger", part(tag, "trigger")),
        ("overlay.panel", part(tag, "content")),
        ("overlay.other", Locator::Key("other")),
    ]
}

#[test]
fn hover_card_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "HoverCard",
        OfficialSkin::app(
            r#"
col(gap: 8px, align_x: .start) {
    official::HoverCard(title: "Project information", delay: 24ms)
    button(key: "other", a11y_label: "Other", w: 80px, h: 34px)
}
"#,
        ),
        r#"
col(gap: 8px, align_x: .start) {
    hover_card(delay: 24ms) {
        frame(a11y_label: "Preview", w: 120px, h: 34px) @wire(headless::HoverCard::Trigger) as part trigger
        col(w: 180px, a11y_label: "Project information") @wire(headless::HoverCard::Content) as part content {
            text("Project information")
        }
    }
    button(key: "other", a11y_label: "Other", w: 80px, h: 34px)
}
"#,
        &hover_locators("hover_card"),
        expanded_axes(HOVER_INPUTS),
        app::run_hover_card_contract,
    );
}

#[test]
fn tooltip_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "Tooltip",
        OfficialSkin::app(
            r#"
col(gap: 8px, align_x: .start) {
    official::Tooltip(message: "Project help", delay: 24ms)
    button(key: "other", a11y_label: "Other", w: 80px, h: 34px)
}
"#,
        ),
        r#"
col(gap: 8px, align_x: .start) {
    tooltip(delay: 24ms) {
        button(a11y_label: "Help", w: 108px, h: 34px) @wire(headless::Tooltip::Trigger) as part trigger
        text("Project help") @wire(headless::Tooltip::Content) as part content
    }
    button(key: "other", a11y_label: "Other", w: 80px, h: 34px)
}
"#,
        &hover_locators("tooltip"),
        expanded_axes(HOVER_INPUTS),
        app::run_tooltip_contract,
    );
}

#[test]
fn toast_viewport_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "ToastViewport",
        OfficialSkin::app("official::ToastViewport"),
        r#"
toast_viewport(w: 240px, visible_count: 1, hit: .passthrough) {
    row(h: 44px, gap: 8px) @wire(headless::ToastViewport::Item) as part item {
        text("") @wire(headless::ToastViewport::Message) as part message
        button(a11y_label: "Dismiss", w: 96px, h: 36px) @wire(headless::ToastViewport::ToastDismiss) as part toast_dismiss
    }
}
"#,
        &[
            ("toast.root", Locator::Control("toast_viewport")),
            ("toast.item", first_part("toast_viewport", "item")),
            (
                "toast.dismiss",
                first_part("toast_viewport", "toast_dismiss"),
            ),
        ],
        expanded_axes(STANDARD_INPUTS),
        app::run_toast_viewport_contract,
    );
}

#[test]
fn radial_menu_contract_on_official_and_minimal_skins() {
    run_expanded_case(
        "RadialMenu",
        OfficialSkin {
            component: "@fret_ui/hud_recipes",
            theme: None,

            specimen: r#"
official::RadialWheel(items: [{ id: "east", label: "East" }, { id: "west", label: "West" }], size: 200) {
    on select(id) => emit radial_selected(id)
}
"#,
            parked_editor: None,
        },
        r#"
radial_menu(w: 190px, h: 190px, a11y_label: "Action wheel", deadzone: 20, hit: .opaque, value: null) {
    on change(id) => { if (id != null) { emit radial_selected(id ?? "") } }
    text("East", item_key: "east", hit: .none, offset_inline: 8px, offset_block: 80px, anchor: .top_end) @wire(headless::RadialMenu::Item) as part item
    text("West", item_key: "west", hit: .none, offset_inline: 8px, offset_block: 80px, anchor: .top_start) @wire(headless::RadialMenu::Item) as part item
}
"#,
        &[
            ("radial.root", Locator::Control("radial_menu")),
            ("radial.east", item("radial_menu", "item", "east")),
        ],
        expanded_axes(&[
            Modality::Mouse,
            Modality::Keyboard,
            Modality::Touch,
            Modality::AccessKit,
            Modality::Gamepad(SeatId(2)),
        ]),
        game::run_radial_menu_contract,
    );
}
