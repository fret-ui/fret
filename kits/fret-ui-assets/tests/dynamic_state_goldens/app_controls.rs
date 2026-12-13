use std::{env, time::Duration};

use fret_base::{ControlEvent, ControlInput, PartId};
use fret_core::{
    ChangeSource, InputEvent, KeyCode, KeyStroke, Modifiers, PointerButton, PointerId, PseudoState,
    SeatId, UiValue, behaviors::MotionProperty, input::PointerPhase, layout::Direction,
    paint::PaintCache, semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_render::{BorderStyle, Color, Rect};
use fret_test::{Finder, FretTester, golden::GoldenTolerance};
use fret_tooling::oracle::{OracleStatus, OracleVerdict, inspect_drawlist_focus};

use crate::{
    craft_harness::{key_down, only as find},
    fixtures::{
        STATE_TOLERANCE, assert_gpu_and_cpu_parity, capture_gpu, maybe_save_artifact,
        mount_dynamic_scene, mount_dynamic_scene_with_store, mouse,
    },
};

#[test]
fn command_palette_press_preserves_the_current_row_inset() {
    for registry in ["app", "studio"] {
        let call = if registry == "app" {
            "CommandPalette(open <=> open, items: [{ id: 1, label: \"Align\" }])"
        } else {
            "CommandPalette(open <=> open, query <=> query, commands: [{ id: 1, label: \"Align\" }])"
        };
        for theme in ["light", "dark", "high_contrast"] {
            let (theme_name, tokens, base_theme) = if registry == "studio" {
                (format!("studio_{theme}"), "StudioTokens", "dark")
            } else {
                (theme.to_owned(), "AppTokens", "light")
            };
            let source = format!(
                r#"@fret(1)
import {{ {theme_name} }} from "@fret_ui/{registry}/themes/{theme}.fret"
import {{ {tokens} }} from "@fret_ui/{registry}/themes/{base_theme}.fret"
import "@fret_ui/{registry}/components/command_palette.fret"
export component Scene() {{
    state open: Bool = true
    {query}
    col(w: 100%, h: 100%, bg: ${tokens}.surface.base) @theme(apply: {theme_name}) {{
        {call}
    }}
}}
"#,
                query = if registry == "studio" {
                    r#"state query: String = """#
                } else {
                    ""
                }
            );
            let mut ui = mount_dynamic_scene(&source, [440, 360], 1.0, Direction::Ltr, |env| {
                env.high_contrast = theme == "high_contrast";
                if registry == "studio" {
                    *env = env.with_font_scale(2.0);
                }
            });
            let row = find(
                &ui,
                Finder::Label("Align").and(Finder::Role(SemanticsRole::Option)),
            );
            let edit = ui.tree.focused().expect("search retains focus in palette");
            assert_eq!(
                ui.tree.semantic_node(edit).unwrap().active_descendant,
                Some(row)
            );
            let inset = |ui: &FretTester| {
                ui.tree
                    .style(row)
                    .unwrap()
                    .decoration
                    .and_then(|decoration| {
                        decoration
                            .shadows
                            .into_iter()
                            .find(|shadow| shadow.inset && shadow.spread == 2.0)
                    })
            };
            let resting = ui.tree.style(row).unwrap().background;
            let current_inset = inset(&ui).expect("current result has a 2px inset");
            mouse(&mut ui, PointerPhase::Move([0.0; 2]), row);
            mouse(&mut ui, PointerPhase::Down(PointerButton::Primary), row);
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.tree.pseudo_state(row).contains(PseudoState::ACTIVE));
            assert_eq!(ui.tree.state_attr(row, "data-active"), Some("true"));
            assert_eq!(inset(&ui), Some(current_inset), "{registry} {theme}");
            assert_ne!(ui.tree.style(row).unwrap().background, resting);
            if env::var_os("FRET_SAVE_T2_ARTIFACTS").is_some() {
                let size = [440, 360];
                let gpu = capture_gpu(&ui, size).unwrap();
                maybe_save_artifact(
                    &format!("dynamic_{registry}_palette_{theme}_pressed"),
                    &gpu.image,
                );
            }
        }
    }
}

#[test]
fn app_invalid_controls_keep_a_border_and_add_a_halo_on_focus() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import { SegmentedControl } from "@fret_ui/app/components/segmented_control.fret"

import { Slider } from "@fret_ui/app/components/slider.fret"

import { Switch } from "@fret_ui/app/components/switch.fret"

import { Toggle } from "@fret_ui/app/components/toggle.fret"

export component Scene() {
    state writing: Bool = true
    state pinned: Bool = true
    state segment: RowKey? = 1u64
    state gain: Number = 60
    col(w: 100%, h: 100%, pad: $AppTokens.space.lg, gap: $AppTokens.space.md, bg: $AppTokens.surface.base) {
        Switch(checked <=> writing, label: "Write", aria_invalid: true)
        Toggle(checked <=> pinned, label: "Pin", aria_invalid: true)
        SegmentedControl(
            items: [{ id: 1u64, label: "Summary" }],
            selected <=> segment,
            aria_invalid: true,
        )
        Slider(value <=> gain, label: "Gain", aria_invalid: true)
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [360, 240], 1.0, Direction::Ltr, |_| {});
    let nodes = [
        find(
            &ui,
            Finder::Label("Write").and(Finder::Role(SemanticsRole::Switch)),
        ),
        find(
            &ui,
            Finder::Label("Pin").and(Finder::Role(SemanticsRole::Button)),
        ),
        find(
            &ui,
            Finder::Label("Summary").and(Finder::Role(SemanticsRole::RadioButton)),
        ),
        find(&ui, Finder::Key("slider_thumb")),
    ];
    let resting = nodes.map(|node| ui.tree.style(node).unwrap());
    assert_eq!(ui.tree.focused(), None);
    for style in &resting {
        assert!(
            style.border_width > 0.0
                || style
                    .border_width_overrides
                    .into_iter()
                    .flatten()
                    .any(|w| w > 0.0),
            "invalid resting control must render a visible border"
        );
        assert!(style.border_color.r > style.border_color.g);
        assert!(style.border_color.a > 0.7);
        assert_eq!(style.decoration.as_ref().map_or(0.0, |d| d.ring_width), 0.0);
    }
    let tolerance = GoldenTolerance {
        max_channel_delta: 4,
        max_differing_pixels: 1350,
    };
    assert_gpu_and_cpu_parity("dynamic_app_unfocused_validation", &mut ui, tolerance);
    for node in nodes {
        key_down(&mut ui, KeyCode::Tab);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(node));
        let focused = ui.tree.style(node).unwrap();
        assert!(
            focused.border_width > 0.0
                || focused
                    .border_width_overrides
                    .into_iter()
                    .flatten()
                    .any(|w| w > 0.0)
        );
        assert!(focused.border_color.r > focused.border_color.g && focused.border_color.a > 0.7);
        let ring = focused.decoration.unwrap();
        assert!(ring.ring_width >= 2.0 && ring.ring_color.r > ring.ring_color.g);
    }
    assert_gpu_and_cpu_parity("dynamic_app_focused_validation", &mut ui, tolerance);
}

#[test]
fn app_tabs_keep_pending_paint_separate_from_selection() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import { Tabs } from "@fret_ui/app/components/tabs.fret"

extern selected_tab: RowKey? = "selected_tab"

action select(RowKey)

export component Scene() {
    Tabs(selected <=> selected_tab, items: [{ id: 1u64, label: "Accepted" }, { id: 2u64, label: "Pending" }]) {
        on change(key) => emit select(key)
    }
}
"#;
    let mut store = DataStore::new();
    let tab_path = store.path("selected_tab");
    assert!(store.set(tab_path, UiValue::U64(1)));
    let mut ui =
        mount_dynamic_scene_with_store(source, [320, 120], 1.0, Direction::Ltr, store, |_| {});
    let [accepted, next] = Finder::Key("tab").find(&ui.snapshot()).try_into().unwrap();
    let idle = ui.tree.style(next).unwrap().border_color;
    let root = ui.root();
    assert!(
        ui.base
            .handle(
                &mut ui.tree,
                &mut ui.store,
                root,
                ControlInput {
                    target: next,
                    seat: SeatId::PRIMARY,
                    source: ChangeSource::Keyboard,
                    event: ControlEvent::Preview(UiValue::U64(2)),
                }
            )
            .is_some()
    );
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.state_attr(accepted, "data-state"), Some("selected"));
    assert_eq!(ui.tree.state_attr(next, "data-state"), Some("pending"));
    let pending = ui.tree.style(next).unwrap();
    assert_ne!(pending.border_color, idle);
    assert_eq!(
        pending.decoration.unwrap().border_style,
        BorderStyle::Dashed
    );
}

#[test]
fn app_tooltip_reopens_from_its_in_flight_exit_opacity() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import { Tooltip } from "@fret_ui/app/components/tooltip.fret"

export component Scene() {
    col(w: 100%, h: 100%, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) {
        Tooltip(message: "Inspect the source", delay: 0ms)
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [320, 200], 1.0, Direction::Ltr, |env| {
        env.reduced_motion = Some(false);
    });
    let trigger = find(&ui, Finder::Key("tooltip_trigger"));
    let controller = ui.base.control(find(&ui, Finder::Key("tooltip"))).unwrap();
    let panel = ui
        .base
        .state(controller)
        .unwrap()
        .part(PartId("content"))
        .unwrap();
    mouse(&mut ui, PointerPhase::Move([0.0; 2]), trigger);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(120)).unwrap();
    assert!(ui.tree.layers().contains(panel));
    ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [310.0, 190.0]));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(35)).unwrap();
    let exiting = ui
        .tree
        .motion_sample(panel, MotionProperty::Opacity)
        .expect("retained exit opacity")[0];
    assert!(
        (0.0..1.0).contains(&exiting) && exiting > 0.0,
        "opacity during exit: {exiting}"
    );
    mouse(&mut ui, PointerPhase::Move([0.0; 2]), trigger);
    ui.pump(Duration::ZERO).unwrap();
    let reopened = ui
        .tree
        .motion_sample(panel, MotionProperty::Opacity)
        .expect("reopen opacity")[0];
    assert!(
        (reopened - exiting).abs() < 0.01,
        "opacity snapped from {exiting} to {reopened}"
    );
    ui.pump(Duration::from_millis(120)).unwrap();
    assert!(ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.style(panel).unwrap().opacity, 1.0);
}

#[test]
fn gpu_dynamic_carousel_rotation_control() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import { Carousel } from "@fret_ui/app/components/carousel.fret"

export component Scene() {
    state page: Int = 1
    col(w: 440px, h: 180px, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) {
        Carousel(
            page <=> page,
            autoplay: 1500,
            slides: [{ id: 1u64, label: "Morning light" }, { id: 2u64, label: "Evening light" }],
        )
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [440, 180], 1.0, Direction::Ltr, |_| {});
    let toggle = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&node| ui.mounted().unwrap().part(node) == Some("autoplay_toggle"))
        .expect("Carousel autoplay_toggle part");
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(toggle));
    assert_eq!(
        ui.tree.semantic_node(toggle).unwrap().label.as_deref(),
        Some("Pause slide rotation")
    );
    let visible_caption = |ui: &FretTester| {
        ui.tree
            .children(toggle)
            .iter()
            .copied()
            .filter(|&child| {
                ui.tree.style(child).is_some_and(|s| {
                    s.display != fret_core::layout::Display::None
                        && s.display_mode != fret_core::layout::DisplayMode::None
                })
            })
            .find_map(|child| match ui.tree.text_content(child) {
                Some(fret_core::text::TextContent::Plain(text)) => Some(text.to_owned()),
                _ => None,
            })
    };
    assert_eq!(
        visible_caption(&ui).as_deref(),
        Some("Pause slide rotation")
    );
    let playing = assert_gpu_and_cpu_parity("dynamic_carousel_playing", &mut ui, STATE_TOLERANCE);
    key_down(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.tree.semantic_node(toggle).unwrap().label.as_deref(),
        Some("Start slide rotation")
    );
    assert_eq!(
        visible_caption(&ui).as_deref(),
        Some("Start slide rotation")
    );
    assert_eq!(ui.tree.state_attr(toggle, "data-autoplay"), Some("paused"));
    let paused = assert_gpu_and_cpu_parity("dynamic_carousel_paused", &mut ui, STATE_TOLERANCE);
    assert_ne!(playing.bytes(), paused.bytes());
}

#[test]
fn gpu_dynamic_pagination_jumps_and_shrinks_the_window() {
    use fret_core::semantics::AriaCurrent;

    let source = r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"

import { Pagination } from "@fret_ui/app/components/pagination.fret"

extern readonly page_count: Int

export component Scene() {
    state page: Int = 6
    col(w: 520px, h: 100px, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) {
        Pagination(page <=> page, page_count: page_count)
    }
}
"#;
    let mut store = DataStore::new();
    let count = store.path("page_count");
    assert!(store.set(count, 12.into()));
    let mut ui =
        mount_dynamic_scene_with_store(source, [520, 100], 1.0, Direction::Ltr, store, |_| {});
    let count = ui.store.path("page_count");
    let ellipses = |ui: &FretTester| {
        ui.mounted()
            .unwrap()
            .live_nodes()
            .filter(|&node| {
                ui.tree.key(node) == Some("pagination_ellipsis")
                    && ui.tree.eligibility(node).is_painted()
            })
            .count()
    };
    assert_eq!(ellipses(&ui), 2);
    let middle = assert_gpu_and_cpu_parity("dynamic_pagination_middle", &mut ui, STATE_TOLERANCE);
    let last = Finder::Role(SemanticsRole::Button).and(Finder::Label("Page 12"));
    ui.click(&last, true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ellipses(&ui), 1);
    let next = find(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Next")),
    );
    assert!(ui.tree.pseudo_state(next).contains(PseudoState::DISABLED));
    let end = assert_gpu_and_cpu_parity("dynamic_pagination_last", &mut ui, STATE_TOLERANCE);
    assert_ne!(middle.bytes(), end.bytes());

    assert!(ui.store.set(count, 4.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ellipses(&ui), 0);
    let current = find(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Page 4")),
    );
    assert_eq!(
        ui.tree
            .semantic_node(current)
            .unwrap()
            .properties
            .unwrap()
            .current,
        Some(AriaCurrent::Page)
    );
    assert!(ui.tree.pseudo_state(next).contains(PseudoState::DISABLED));
    let shrunk = assert_gpu_and_cpu_parity("dynamic_pagination_shrunk", &mut ui, STATE_TOLERANCE);
    assert_ne!(end.bytes(), shrunk.bytes());
}

#[test]
fn gpu_dynamic_select_keeps_its_open_popup_after_selection() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import { Select } from "@fret_ui/app/components/select.fret"

export component Scene() {
    state choice: String? = "Linen"
    col(w: 320px, h: 230px, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) {
        Select(
            label: "Material",
            value <=> choice,
            items: ["Linen", "Canvas", "Wool"],
            close_on_select: false,
        )
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [320, 230], 1.0, Direction::Ltr, |_| {});
    ui.click(&Finder::Key("select_trigger"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let canvas = Finder::Role(SemanticsRole::Option).and(Finder::Label("Canvas"));
    let [option] = canvas.find(&ui.snapshot()).try_into().unwrap();
    assert_ne!(ui.tree.state_attr(option, "data-selected"), Some("true"));
    ui.click(&canvas, true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.state_attr(option, "data-selected"), Some("true"));
    let panel = find(&ui, Finder::Key("select_options"));
    assert!(ui.tree.layers().contains(panel));
    assert_gpu_and_cpu_parity("dynamic_select_stays_open", &mut ui, STATE_TOLERANCE);
}

#[test]
fn gpu_dynamic_file_dropzone_distinguishes_drag_validation_and_disabled() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import { FileDropzone } from "@fret_ui/app/components/file_dropzone.fret"

extern readonly invalid: Bool

extern readonly disabled: Bool

export component Scene() {
    col(w: 340px, h: 218px, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) {
        FileDropzone(
            show_browse: true,
            disabled: disabled == true,
            error: invalid == true ? "Choose a PNG image" : "",
        )
    }
}
"#;
    let mut store = DataStore::new();
    let invalid = store.path("invalid");
    let disabled = store.path("disabled");
    assert!(store.set(invalid, false.into()));
    assert!(store.set(disabled, false.into()));
    let mut ui =
        mount_dynamic_scene_with_store(source, [340, 218], 1.0, Direction::Ltr, store, |_| {});
    let zone = find(&ui, Finder::Key("file_dropzone"));
    let baseline =
        assert_gpu_and_cpu_parity("dynamic_file_dropzone_idle", &mut ui, STATE_TOLERANCE);
    let bounds = ui.tree.bounds(zone).unwrap();
    ui.dispatch(InputEvent::ExternalFileHover {
        paths: vec!["image.png".into()],
        point: [bounds.x + 8.0, bounds.y + 8.0],
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
    let dragging =
        assert_gpu_and_cpu_parity("dynamic_file_dropzone_dragging", &mut ui, STATE_TOLERANCE);
    assert_ne!(baseline.bytes(), dragging.bytes());

    let invalid = ui.store.path("invalid");
    assert!(ui.store.set(invalid, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    let danger =
        assert_gpu_and_cpu_parity("dynamic_file_dropzone_invalid", &mut ui, STATE_TOLERANCE);
    assert_ne!(danger.bytes(), dragging.bytes());

    let disabled = ui.store.path("disabled");
    assert!(ui.store.set(disabled, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    let disabled_image =
        assert_gpu_and_cpu_parity("dynamic_file_dropzone_disabled", &mut ui, STATE_TOLERANCE);
    assert_ne!(danger.bytes(), disabled_image.bytes());
}

#[test]
fn gpu_dynamic_select_collision_flip_and_focus_ring() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import "@fret_ui/app/components/select.fret" as selects

export component Scene() {
    state selected: String? = "vulkan"
    state open: Bool? = false
    col(w: 320px, h: 220px, bg: $AppTokens.surface.base, pad: 16px) {
        frame(h: 136px)
        selects::Select(
            label: "Render Backend",
            items: ["vulkan", "metal", "dx12", "webgpu"],
            value <=> selected,
            open <=> open,
            w: 240px,
        )
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [320, 220], 1.0, Direction::Ltr, |_| {});
    let root = ui.root();
    let resting_draw = ui.draw_list().clone();
    let _ = ui.dispatch(InputEvent::WindowFocus(true));
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Tab, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    let focused_draw = ui.draw_list().clone();

    let focus_finding = inspect_drawlist_focus(
        &ui.tree,
        root,
        Rect::new(0.0, 0.0, 320.0, 220.0),
        &resting_draw,
        &focused_draw,
        &PaintCache::new(),
        Color::from_srgb8(18, 18, 18, 255),
    )
    .expect("focused Select trigger must produce focus oracle finding");
    assert_eq!(
        focus_finding.verdict,
        OracleVerdict::Pass,
        "focused Select trigger must have visible focus ring: {focus_finding:?}",
    );
    assert_eq!(focus_finding.status, OracleStatus::Enforced);

    // Open Select via Space near bottom edge so the popup flips upward inside viewport.
    let trigger = ui.tree.focused().expect("Select trigger must be focused");
    let trigger_bounds = ui.tree.visual_bounds(trigger).expect("trigger bounds");
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
        repeat: false,
    });
    let _ = ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
    });
    ui.pump(Duration::from_millis(16)).unwrap();

    let layers: Vec<_> = ui.tree.layers().paint_order_in(root).collect();
    assert!(
        !layers.is_empty(),
        "Select popup layer must open on keyboard activation"
    );
    let popup_bounds = ui.tree.visual_bounds(layers[0].root).expect("popup bounds");
    assert!(
        popup_bounds.y >= 0.0 && popup_bounds.y + popup_bounds.height <= 220.5,
        "flipped Select popup must stay inside viewport: {popup_bounds:?}",
    );
    assert!(
        popup_bounds.y + popup_bounds.height <= trigger_bounds.y + 4.0,
        "Select anchored near bottom must flip above trigger: popup={popup_bounds:?} trigger={trigger_bounds:?}",
    );

    let image = assert_gpu_and_cpu_parity(
        "dynamic_select_flip_and_focus",
        &mut ui,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 900,
        },
    );
    assert_eq!(image.size(), [320, 220]);
}
