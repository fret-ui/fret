use std::fs;

use fret_core::{KeyCode, KeyStroke, layout::ViewportMetrics, text::TextContent};
use fret_data::{
    SurfaceEnvironment,
    asset::{AssetBytes, MemoryAssetProvider},
    frame::SurfaceFrameInput,
};

use super::*;

#[test]
fn settings_content_and_switch_hit_area_fit_at_window_and_text_scales() {
    let source = include_str!("../../ui/settings.fret");
    let blueprint = fret_data::parse_blueprint(source).unwrap();
    let mut text = TextLayoutCache::with_bundled_fonts();
    for size in [[320.0, 200.0], [420.0, 260.0]] {
        for dpi in [1.0, 2.0] {
            for font_scale in [1.0, 2.0] {
                let (mut mount, settings, mut ui) = mount_settings(blueprint.clone()).unwrap();
                let viewport = ViewportMetrics::new(size);
                let env = SurfaceEnvironment::new(viewport, dpi, dpi).with_font_scale(font_scale);
                ui.store.set_surface_environment(&ui.tree, ui.root, env);
                let input = SurfaceFrameInput::new(ui.root, env.viewport, dpi, 0.0);
                let node = |key| ui.tree.find_by_key(ui.root, key).unwrap();
                let (heading, toggle, status) = (
                    node("settings-heading"),
                    node("details-toggle"),
                    node("details-status"),
                );
                let track = node("details-track");
                let label = node("details-label");
                let page = node("settings-page");

                let thumb = ui.tree.children(track)[0];
                for (locale, direction) in [
                    ("en", fret_core::Direction::Ltr),
                    ("ar", fret_core::Direction::Rtl),
                ] {
                    ui.store.set_system_locale(Some(locale), direction);
                    for checked in [false, true] {
                        let _ = ui.store.set_typed(settings.show_details, checked);
                        ui.step(input, &mut text, [&mut mount]).unwrap();
                        let bounds = |node| ui.tree.bounds(node).unwrap();
                        let page = ui.tree.layout_box_model(page).unwrap().content;
                        let heading = bounds(heading);
                        let trigger = bounds(toggle);
                        let status = bounds(status);
                        let label_box = ui.tree.layout_box_model(toggle).unwrap().content;
                        for (inner, outer) in [
                            (heading, page),
                            (trigger, page),
                            (status, page),
                            (bounds(track), label_box),
                            (bounds(thumb), bounds(track)),
                            (bounds(label), label_box),
                        ] {
                            assert!(
                                inner.width > 0.0
                                    && inner.height > 0.0
                                    && inner.x >= outer.x
                                    && inner.y >= outer.y
                                    && inner.x + inner.width <= outer.x + outer.width + 0.01
                                    && inner.y + inner.height <= outer.y + outer.height + 0.01,
                                "{inner:?} outside {outer:?} at {size:?}, dpi {dpi}, text {font_scale}, checked {checked}"
                            );
                        }
                        assert_eq!(ui.tree.root_direction(), direction);
                        let track_bounds = bounds(track);
                        let thumb_bounds = bounds(thumb);
                        assert_eq!(
                            thumb_bounds.x + thumb_bounds.width * 0.5
                                > track_bounds.x + track_bounds.width * 0.5,
                            checked
                        );
                        assert!(heading.y + heading.height <= trigger.y);
                        assert!(trigger.y + trigger.height <= status.y);
                        assert!(trigger.height >= 44.0 && trigger.width >= 44.0);
                        let x = trigger.x + trigger.width * 0.5;
                        let y = trigger.y + trigger.height * 0.5;
                        for point in [
                            [x, y],
                            [trigger.x + 1.0, y],
                            [trigger.x + trigger.width - 1.0, y],
                            [x, trigger.y + 1.0],
                            [x, trigger.y + trigger.height - 1.0],
                        ] {
                            assert_eq!(ui.tree.hit_test(ui.root, point), Some(toggle), "{point:?}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn the_switch_writes_back_and_a_file_save_updates_the_same_mount() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.fret");
    let source = include_str!("../../ui/settings.fret");
    fs::write(&path, source).unwrap();
    // Feed the saved file through the asset provider without starting an OS watcher.
    let mut assets = MemoryAssetProvider::default();
    let uri = AssetUri::new("settings.fret").unwrap();
    assets
        .insert(
            uri.as_str(),
            AssetBytes::Shared(fs::read(&path).unwrap().into()),
        )
        .unwrap();
    let LoadOutcome::Ready(blueprint) = load_blueprint(&mut assets, &uri).unwrap() else {
        panic!("settings is pending");
    };
    let mut live = LiveBlueprint::new(uri.clone(), &blueprint);
    let (mut mount, mut settings, mut ui) = mount_settings(blueprint).unwrap();
    let mut text = TextLayoutCache::with_bundled_fonts();
    let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([420.0, 260.0]), 1.0, 0.0);
    ui.step(input, &mut text, [&mut mount]).unwrap();
    let toggle = ui.tree.find_by_key(ui.root, "details-toggle").unwrap();
    let heading = ui.tree.find_by_key(ui.root, "settings-heading").unwrap();
    let status = ui.tree.find_by_key(ui.root, "details-status").unwrap();
    assert!(ui.tree.set_focus_in(ui.root, toggle));
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    for event in [
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        },
        InputEvent::KeyUp { stroke },
    ] {
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event,
            Default::default(),
        );
        assert!(response.consumed);
    }
    assert_eq!(ui.store.get_typed(settings.show_details), Some(false));
    let batch = ui
        .publish_with_mount_deltas(&mut text, [&mut mount], |_, _, _, _| {})
        .unwrap();
    settings.apply(&mut mount, &mut ui, batch.actions).unwrap();
    assert_eq!(ui.store.get_typed(settings.show_details), Some(true));
    ui.step(input, &mut text, [&mut mount]).unwrap();
    assert_eq!(
        ui.tree.text_content(status).map(TextContent::as_str),
        Some("Connection: online")
    );

    assets
        .insert(
            uri.as_str(),
            AssetBytes::Static(b"@fret(1)\nexport component Settings() {"),
        )
        .unwrap();
    let root = mount.root();
    assert!(
        live.reload_with(
            &mut assets,
            &mut ui.tree,
            root,
            &mut ui.store,
            &mut mount,
            |tree, store, mount, replacement| {
                ui.controls.reload(tree, store, mount, replacement)
            },
        )
        .is_err()
    );
    assert!(live.banner_diagnostic().is_some());
    assert_eq!(ui.tree.focused(), Some(toggle));
    assert_eq!(
        ui.tree.text_content(heading).map(TextContent::as_str),
        Some("Settings")
    );
    assert_eq!(ui.store.get_typed(settings.show_details), Some(true));

    fs::write(
        &path,
        source.replace("\"Settings\"", "\"Network settings\""),
    )
    .unwrap();
    assets
        .insert(
            uri.as_str(),
            AssetBytes::Shared(fs::read(&path).unwrap().into()),
        )
        .unwrap();
    live.reload_with(
        &mut assets,
        &mut ui.tree,
        root,
        &mut ui.store,
        &mut mount,
        |tree, store, mount, replacement| ui.controls.reload(tree, store, mount, replacement),
    )
    .unwrap();
    assert!(live.banner_diagnostic().is_none());
    ui.step(input, &mut text, [&mut mount]).unwrap();
    assert_eq!(
        ui.tree.text_content(heading).map(TextContent::as_str),
        Some("Network settings")
    );
    assert_eq!(ui.tree.focused(), Some(toggle));
    assert_eq!(ui.store.get_typed(settings.show_details), Some(true));
    assert_eq!(
        ui.tree.text_content(status).map(TextContent::as_str),
        Some("Connection: online")
    );
}

use fret_core::{DraftRevision, Modifiers, NavDirection};

struct App {
    mount: MountedBlueprint,
    settings: Settings,
    ui: HostedSurface,
    text: TextLayoutCache,
}
impl App {
    fn new() -> Self {
        let (mount, settings, ui) = mount_settings(
            fret_data::parse_blueprint(include_str!("../../ui/settings.fret")).unwrap(),
        )
        .unwrap();
        let mut app = Self {
            mount,
            settings,
            ui,
            text: TextLayoutCache::with_bundled_fonts(),
        };
        app.layout();
        app
    }
    fn node(&self, key: &str) -> NodeId {
        self.ui
            .tree
            .find_unique_by_key(self.ui.root, key)
            .unwrap_or_else(|| panic!("missing {key}"))
    }
    fn layout(&mut self) {
        self.settings.routes.begin_frame();
        let root = self.ui.root;
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([320., 200.]), 1., 0.);
        self.ui
            .step(input, &mut self.text, [&mut self.mount])
            .unwrap();
        self.settings
            .after_flush(
                &mut self.ui.tree,
                &mut self.ui.store,
                &mut self.ui.controls,
                &mut self.mount,
            )
            .unwrap();
        self.settings
            .routes
            .restore_after_layout(&mut self.ui.tree, root, root);
    }
    fn activate(&mut self, key: &str) {
        assert!(
            self.ui.tree.set_focus_in(self.ui.root, self.node(key))
                || self.ui.tree.focused() == Some(self.node(key)),
            "cannot focus {key}"
        );
        self.press(KeyStroke::logical(KeyCode::Space, Default::default()));
    }
    fn press(&mut self, stroke: KeyStroke) {
        for event in [
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
            InputEvent::KeyUp { stroke },
        ] {
            self.ui.controls.dispatch(
                &mut self.ui.tree,
                &mut self.ui.store,
                self.ui.root,
                event,
                Default::default(),
            );
        }
        let batch = self
            .ui
            .publish_with_mount_deltas(&mut self.text, [&mut self.mount], |_, _, _, _| {})
            .unwrap();
        assert_eq!(
            batch
                .actions
                .iter()
                .filter(|a| matches!(a.edit_phase(), None | Some(EditPhase::Commit)))
                .count(),
            1
        );
        self.settings
            .apply(&mut self.mount, &mut self.ui, batch.actions)
            .unwrap();
        self.layout();
    }
    fn dirty_network(&mut self) {
        self.activate("network");
        assert_eq!(*self.settings.routes.view().route(), SettingsRoute::Network);
        self.activate("proxy");
        assert_eq!(
            self.settings.routes.stack().current().draft_revision(),
            DraftRevision::new(1)
        );
    }
}

#[test]
fn mouse_back_pops_once_and_waits_for_consent_on_a_dirty_draft() {
    use fret_core::input::PointerPhase;

    let mut app = App::new();
    let click_back = |app: &mut App, expected_actions: usize| {
        for phase in [
            PointerPhase::Down(PointerButton::Back),
            PointerPhase::Up(PointerButton::Back),
        ] {
            let event = phase.at(PointerId::Mouse, [12., 12.]);
            assert!(app.settings.mouse_back(&mut app.ui, &event));
            let batch = app
                .ui
                .publish_with_mount_deltas(&mut app.text, [&mut app.mount], |_, _, _, _| {})
                .unwrap();
            let count = if matches!(phase, PointerPhase::Down(_)) {
                expected_actions
            } else {
                0
            };
            assert_eq!(batch.actions.len(), count);
            app.settings
                .apply(&mut app.mount, &mut app.ui, batch.actions)
                .unwrap();
            app.layout();
        }
    };
    let forward = PointerPhase::Down(PointerButton::Forward).at(PointerId::Mouse, [12., 12.]);
    assert!(!app.settings.mouse_back(&mut app.ui, &forward));
    app.activate("profile");
    let first = app.settings.routes.view().entry();
    app.activate("again");
    click_back(&mut app, 1);
    assert_eq!(app.settings.routes.view().entry(), first);
    click_back(&mut app, 1);
    assert_eq!(app.settings.routes.view().route(), &SettingsRoute::Home);

    app.dirty_network();
    let network = app.settings.routes.view().entry();
    click_back(&mut app, 1);
    let prompt = app.settings.prompt.unwrap();
    assert_eq!(prompt.button, app.node("discard"));
    assert_eq!(
        app.settings.routes.stack().pending().unwrap().intent(),
        &NavigationIntent::Pop
    );
    click_back(&mut app, 0);
    assert_eq!(app.settings.prompt.unwrap().receipt, prompt.receipt);
    assert_eq!(app.settings.routes.view().entry(), network);
    assert_eq!(app.ui.store.get_typed(app.settings.proxy), Some(true));
    app.activate("discard");
    assert_eq!(app.settings.routes.view().route(), &SettingsRoute::Home);
    assert_eq!(app.ui.store.get_typed(app.settings.proxy), Some(false));
}

#[test]
fn alt_left_prompts_and_stay_preserves_the_network_draft() {
    let mut app = App::new();
    app.dirty_network();
    let network = app.settings.routes.view().entry();
    let modifiers = Modifiers {
        alt: true,
        ..Default::default()
    };
    app.press(KeyStroke::logical(
        KeyCode::Arrow(NavDirection::Left),
        modifiers,
    ));
    assert_eq!(app.settings.routes.view().len(), 2);
    assert_eq!(app.settings.routes.view().entry(), network);
    assert_eq!(
        app.settings.routes.stack().pending().unwrap().intent(),
        &NavigationIntent::Pop
    );
    assert_eq!(
        app.ui
            .tree
            .text_content(app.node("reason"))
            .unwrap()
            .as_str(),
        "Discard proxy changes?"
    );
    assert!(app.settings.prompt.is_some());
    app.activate("stay");
    assert_eq!(app.settings.routes.view().entry(), network);
    assert!(!app.settings.routes.view().pending());
    assert_eq!(app.ui.store.get_typed(app.settings.proxy), Some(true));
    assert_eq!(app.ui.tree.focused(), Some(app.node("proxy")));
}

#[test]
fn a_continuous_edit_requires_fresh_consent() {
    let mut app = App::new();
    app.dirty_network();
    app.activate("back");
    let old = app.settings.prompt.unwrap();
    let old_button = app.ui.tree.occupant_id(old.button).unwrap();
    app.settings.edit_proxy(&mut app.ui.store, false);
    app.activate("discard");
    assert_eq!(
        app.settings.routes.stack().current().draft_revision(),
        DraftRevision::new(2)
    );
    assert_ne!(app.settings.prompt.unwrap().receipt, old.receipt);
    assert!(!old_button.is_live_in(&app.ui.tree));
    assert_eq!(
        app.settings.routes.view().entry(),
        old.receipt.source_entry()
    );
    assert!(app.settings.routes.view().pending());
    app.activate("discard");
    assert_eq!(app.settings.routes.view().route(), &SettingsRoute::Home);
}

#[test]
fn discard_restores_home_scroll_and_focus_after_layout() {
    let mut app = App::new();
    let home = app.settings.routes.view().entry();
    let list = app.node("home-scroll");
    assert!(app.ui.tree.set_scroll_offset(list, [0., 12.]));
    let saved = app.ui.tree.scroll_offset(list);
    assert!(saved[1] > 0.);
    app.dirty_network();
    app.activate("back");
    assert!(app.settings.routes.view().pending());
    app.activate("discard");
    assert_eq!(app.settings.routes.view().entry(), home);
    assert_eq!(app.settings.routes.view().len(), 1);
    assert_eq!(app.ui.store.get_typed(app.settings.proxy), Some(false));
    assert_eq!(app.ui.tree.focused(), Some(app.node("network")));
    assert_eq!(app.ui.tree.scroll_offset(app.node("home-scroll")), saved);
}

#[test]
fn repeated_profile_visits_get_distinct_entries_and_occupants() {
    let mut app = App::new();
    app.activate("profile");
    let first = app.settings.routes.view().entry();
    let label = app.node("profile-id");
    let occupant = app.ui.tree.occupant_id(label).unwrap();
    assert_eq!(
        app.ui.tree.text_content(label).unwrap().as_str(),
        "Profile 42"
    );
    app.activate("again");
    assert_ne!(first, app.settings.routes.view().entry());
    assert_eq!(
        app.settings.routes.view().route(),
        &SettingsRoute::Profile(42)
    );
    assert!(!occupant.is_live_in(&app.ui.tree));
    app.activate("back");
    assert_eq!(app.settings.routes.view().entry(), first);
}

#[test]
fn reload_retires_stale_consent_and_a_new_prompt_can_confirm() {
    let mut app = App::new();
    app.dirty_network();
    app.activate("back");
    let old = app.settings.prompt.unwrap();
    let replacement = include_str!("../../ui/settings.fret")
        .replace("button &discard(", "button &new_discard(")
        .replace(
            "on click => emit confirm_leave()",
            "on click => emit cancel_leave()",
        );
    app.ui
        .controls
        .reload(
            &mut app.ui.tree,
            &mut app.ui.store,
            &mut app.mount,
            fret_data::parse_blueprint(&replacement).unwrap(),
        )
        .unwrap();
    app.layout();
    assert!(app.settings.prompt.is_none());
    assert!(!app.settings.routes.view().pending());
    assert_eq!(app.ui.store.get_typed(app.settings.proxy), Some(true));
    app.ui
        .controls
        .reload(
            &mut app.ui.tree,
            &mut app.ui.store,
            &mut app.mount,
            fret_data::parse_blueprint(include_str!("../../ui/settings.fret")).unwrap(),
        )
        .unwrap();
    app.layout();
    app.activate("back");
    assert_ne!(app.settings.prompt.unwrap().receipt, old.receipt);
    app.activate("discard");
    assert_eq!(app.settings.routes.view().route(), &SettingsRoute::Home);
}

#[test]
fn mouse_back_during_pointer_capture_does_not_queue_a_command() {
    use fret_core::input::{CaptureRequest, PointerCapture, PointerPhase};
    let mut app = App::new();
    app.activate("profile");
    let target = app.node("again");
    assert!(
        app.ui
            .tree
            .capture_pointer(CaptureRequest::pointer(PointerCapture {
                id: PointerId::Mouse,
                button: PointerButton::Primary,
                target,
                pointer_lock: false,
                cancel_on_escape: true
            }))
    );
    let event = PointerPhase::Down(PointerButton::Back).at(PointerId::Mouse, [10., 10.]);
    assert!(app.settings.mouse_back(&mut app.ui, &event));
    let batch = app
        .ui
        .publish_with_mount_deltas(&mut app.text, [&mut app.mount], |_, _, _, _| {})
        .unwrap();
    assert!(batch.actions.is_empty());
}

#[test]
fn mouse_back_yields_to_preedit_and_managed_popovers() {
    use fret_core::{
        FocusMode, NodeKind, NodeStyle,
        behaviors::{Layer, LayerKind, OpenPresentation},
        input::PointerPhase,
        text::TextEditConfig,
    };
    for composing in [true, false] {
        let mut app = App::new();
        app.activate("profile");
        let root = app.ui.root;
        let anchor = app.node("again");
        let tree = &mut app.ui.tree;
        let node = tree
            .spawn_child(
                root,
                NodeKind::Text("edit".into()),
                NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
            )
            .unwrap();
        if composing {
            tree.set_text_input(node, Some(TextEditConfig::default()));
            assert!(tree.set_focus_in(root, node));
            assert!(
                tree.dispatch(
                    root,
                    InputEvent::ImePreedit {
                        text: "draft".into(),
                        selection_utf16: None
                    },
                    Default::default()
                )
                .consumed
            );
        } else {
            tree.open_presentation(OpenPresentation::surface(
                root,
                Layer::new(node, LayerKind::Popover).with(|l| {
                    l.anchor = Some(anchor);
                    l.managed_dismissal = true;
                    l.dismiss_on_escape = true;
                }),
            ))
            .unwrap();
        }
        let pending = tree.pending_actions().len();
        let event = PointerPhase::Down(PointerButton::Back).at(PointerId::Mouse, [10., 10.]);
        assert!(app.settings.mouse_back(&mut app.ui, &event));
        assert_eq!(app.ui.tree.pending_actions().len(), pending);
        if composing {
            assert!(app.ui.tree.marked_range_utf16(node).is_some());
        } else {
            assert!(app.ui.tree.opening_id(node).is_some());
        }
    }
}
