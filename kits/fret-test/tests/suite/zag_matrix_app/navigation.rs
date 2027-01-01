use fret_a11y::accesskit::Role;
use fret_core::{
    InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, PointerButton, PointerId, SeatId,
    UiAction, WakeDemand,
    input::PointerPhase,
    semantics::{AriaCurrent, SemanticsRole},
};
use fret_render::BorderStyle;
use fret_test::{Finder, FretTester};

use super::{
    Projection, accept, advance, center, commit, control, focus, frame, mount, mount_at,
    move_pointer, node, one, part, parts, press, set, timer_wake,
};

const TABS: &str = r#"@fret(1)

import { high_contrast } from "@fret_ui/app/themes"

import { Tabs } from "@fret_ui/app/core"

extern picked: RowKey?

extern manual: Bool

extern rtl: Bool

export component Main() {
    col(w: 100%, h: 100%, pad: 8px, direction: rtl ? .rtl : .ltr) @theme(apply: high_contrast) {
        Tabs(
            selected <=> picked,
            activation: manual ? .Manual : .Automatic,
            label: "Workspace",
            items: [
            { id: 1u64, label: "Architecture and workspace dependencies", content: "Architecture" },
            { id: 2u64, label: "Unavailable administration", disabled: true },
            { id: 3u64, label: "Internationalization and accessibility preferences", content: "Preferences" },
            { id: 4u64, label: "Saved configurations and permissions", content: "Configurations" },
        ],
            w: 280px,
        )
    }
}
"#;

#[track_caller]
fn keyed_part(ui: &FretTester, tag: &str, name: &'static str, key: u64) -> NodeId {
    let mut matches = ui
        .tree
        .node_ids()
        .filter_map(|node| ui.base.control(node).and_then(|id| ui.base.state(id)))
        .filter(|state| state.spec().tag == tag)
        .flat_map(|state| {
            parts(state, name).filter(move |&node| {
                ui.mounted()
                    .unwrap()
                    .active_prop(&ui.store, node, "item-key")
                    == Some(fret_data::UiValue::U64(key))
            })
        });
    let result = matches
        .next()
        .unwrap_or_else(|| panic!("missing {tag} {name} for {key}"));
    assert!(matches.next().is_none(), "duplicate {tag} {name} for {key}");
    result
}

#[test]
fn narrow_two_x_tabs_roam_and_distinguish_the_pending_preview_from_selection() {
    for (activation, direction, forward) in [
        ("manual", "ltr", NavDirection::Right),
        ("automatic", "rtl", NavDirection::Left),
    ] {
        let mut ui = mount_at(
            TABS,
            &[
                ("picked", 1_u64.into()),
                ("manual", (activation == "manual").into()),
                ("rtl", (direction == "rtl").into()),
            ],
            (320.0, 320.0),
            |env| {
                *env = env.with_font_scale(2.0);
                env.high_contrast = true;
            },
        );
        let strip = super::part(&ui, "tabs", "strip");
        let alpha = keyed_part(&ui, "tabs", "tab", 1);
        let beta = keyed_part(&ui, "tabs", "tab", 3);
        let disabled = keyed_part(&ui, "tabs", "tab", 2);
        let alpha_panel = keyed_part(&ui, "tabs", "panel", 1);
        let beta_panel = keyed_part(&ui, "tabs", "panel", 3);
        assert!(ui.tree.local_bounds(strip).unwrap().width <= 320.0);
        let strip_limit = ui.tree.scroll_limit(strip)[0];
        let overflows = if direction == "rtl" {
            strip_limit < 0.0
        } else {
            strip_limit > 0.0
        };
        assert!(
            overflows,
            "long labels overflow the narrow strip (dir={direction}, limit={strip_limit:?})",
        );
        focus(&mut ui, alpha);
        let dispatch_key = |ui: &mut FretTester, key| {
            let stroke = KeyStroke::logical(key, Default::default());
            assert!(
                ui.dispatch(InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false
                })
                .consumed
            );
            ui.dispatch(InputEvent::KeyUp { stroke });
        };
        dispatch_key(&mut ui, KeyCode::Arrow(forward));
        assert_eq!(ui.tree.focused(), Some(beta));
        let native = Projection::new(&ui);
        assert_eq!(native.update.focus, native.id(beta));
        assert!(native.node(disabled).is_disabled());
        if activation == "manual" {
            assert!(ui.take_output().actions().is_empty());
            assert_eq!(ui.tree.state_attr(beta, "data-state"), Some("idle"));
            dispatch_key(&mut ui, KeyCode::Enter);
        }

        let write = commit(&mut ui, "picked", 3_u64.into());
        assert_eq!(ui.tree.state_attr(beta, "data-state"), Some("pending"));
        // Resolve the initial edit projection before the next clocked frame retires the preview.
        ui.with_mount(|tree, store, _, mount| mount.flush(tree, store))
            .unwrap()
            .unwrap();
        ui.layout();
        assert_eq!(ui.tree.state_attr(alpha, "data-state"), Some("selected"));
        let alpha_style = ui.tree.style(alpha).unwrap();
        let beta_style = ui.tree.style(beta).unwrap();
        assert_eq!(
            beta_style
                .decoration
                .map_or(BorderStyle::Solid, |decoration| decoration.border_style),
            BorderStyle::Solid
        );
        assert_ne!(alpha_style.border_color, beta_style.border_color);
        assert_ne!(alpha_style.background, beta_style.background);
        let native = Projection::new(&ui);
        assert_eq!(native.node(alpha).is_selected(), Some(true));
        assert_eq!(native.node(beta).is_selected(), Some(false));
        assert_eq!(native.node(alpha).controls(), [native.id(alpha_panel)]);
        assert!(native.bridge.published_id(beta_panel).is_none());

        advance(&mut ui, 100);
        assert_eq!(ui.tree.state_attr(beta, "data-state"), Some("idle"));
        assert!(control(&ui, "tabs").edit_key().is_some());
        assert_eq!(Projection::new(&ui).node(alpha).is_selected(), Some(true));
        accept(&mut ui, &write, 3_u64.into());
        assert_eq!(ui.tree.state_attr(beta, "data-state"), Some("selected"));
        let native = Projection::new(&ui);
        assert_eq!(native.node(beta).is_selected(), Some(true));
        assert_eq!(native.node(beta).controls(), [native.id(beta_panel)]);
        assert!(native.bridge.published_id(alpha_panel).is_none());
        assert!(ui.take_output().actions().is_empty());
    }
}

const CLOSABLE_TABS: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Tabs, TabItem } from "@fret_ui/app/core"

extern picked: RowKey?

extern middle: Bool

action close_tab(RowKey) = "tabs.close"

export component Main() {
    let notes: TabItem = { id: 5u64, label: "Notes" }
    let draft: TabItem = { id: 6u64, label: "Draft", closable: true }
    let locked: TabItem = { id: 7u64, label: "Locked", disabled: true }
    let settings: TabItem = { id: 8u64, label: "Settings" }
    let items: List<TabItem> = middle ? [notes, draft, locked, settings] : [notes, locked, settings]
    col(w: 100%, h: 100%, pad: 8px) {
        Tabs(selected <=> picked, items: items) {
            on close(key) => emit close_tab(key)
        }
    }
}
"#;

#[test]
fn closing_an_active_tab_requests_its_key_and_restores_focus_to_the_enabled_successor() {
    let mut ui = mount(
        CLOSABLE_TABS,
        &[("picked", 6_u64.into()), ("middle", true.into())],
    );
    let draft = keyed_part(&ui, "tabs", "tab", 6);
    let close = keyed_part(&ui, "tabs", "close", 6);
    let settings = keyed_part(&ui, "tabs", "tab", 8);
    focus(&mut ui, draft);
    Projection::new(&ui).invoke(&mut ui, close);
    let actions = ui.take_output().into_actions();
    let [
        UiAction::Trigger {
            action,
            payload: Some(key),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("exactly one tab close request: {actions:?}")
    };
    assert_eq!(
        ui.store.action_interner().resolve(*action),
        Some("tabs.close")
    );
    assert_eq!(*key, fret_data::UiValue::U64(6));
    assert_eq!(Projection::new(&ui).node(draft).is_selected(), Some(true));

    set(&mut ui, "middle", false);
    assert!(ui.tree.kind(draft).is_none());
    assert_eq!(ui.tree.focused(), Some(settings));
    let fallback = commit(&mut ui, "picked", 8_u64.into());
    accept(&mut ui, &fallback, 8_u64.into());
    let native = Projection::new(&ui);
    assert_eq!(native.node(settings).is_selected(), Some(true));
    assert_eq!(native.update.focus, native.id(settings));
    assert!(ui.take_output().actions().is_empty());
}

const NESTED_ACCORDIONS: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Accordion } from "@fret_ui/app/core"

export component Main() {
    col(w: 100%, h: 100%, pad: 12px) {
        button(a11y_label: "Secondary seat", key: "peer", w: 180px, h: 28px)
        Accordion(items: [
            { id: 9u64, label: "Overview" },
            { id: 10u64, label: "Advanced" },
        ], expanded: 10u64) {
            fill content(section) {
                if (section.id == 10u64) {
                    Accordion(
                        items: [
                        { id: 11u64, label: "Audio" },
                        { id: 12u64, label: "Video" },
                        { id: 13u64, label: "Unavailable", disabled: true },
                    ],
                        expanded: 11u64,
                        heading_level: 4,
                    )                }
            }
        }
    }
}
"#;

#[test]
fn nested_accordion_home_end_stays_in_its_own_group_and_preserves_the_other_seat() {
    let mut ui = mount_at(NESTED_ACCORDIONS, &[], (320.0, 360.0), |env| {
        env.reduced_motion = Some(true)
    });
    let inner_first = keyed_part(&ui, "accordion", "trigger", 11);
    let inner_last = keyed_part(&ui, "accordion", "trigger", 12);
    let outer_first = keyed_part(&ui, "accordion", "trigger", 9);
    let outer_last = keyed_part(&ui, "accordion", "trigger", 10);
    let peer = node(&ui, "peer");
    let second = SeatId(2);
    assert!(ui.tree.set_focus_for_seat(ui.root(), second, peer));
    focus(&mut ui, inner_first);
    for (key, expected) in [(KeyCode::End, inner_last), (KeyCode::Home, inner_first)] {
        assert!(press(&mut ui, key).consumed);
        assert_eq!(ui.tree.focused(), Some(expected));
        let native = Projection::new(&ui);
        assert_eq!(native.update.focus, native.id(expected));
        assert_eq!(native.node(outer_last).is_expanded(), Some(true));
        assert_eq!(native.node(inner_first).is_expanded(), Some(true));
        assert_eq!(ui.tree.focused_for_seat(second), Some(peer));
    }
    focus(&mut ui, outer_first);
    assert!(press(&mut ui, KeyCode::End).consumed);
    assert_eq!(ui.tree.focused(), Some(outer_last));
    assert_eq!(ui.tree.focused_for_seat(second), Some(peer));
    assert!(ui.take_output().actions().is_empty());
}

const CAROUSEL: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Carousel } from "@fret_ui/app/core"

extern page: Int

export component Main() {
    col(w: 100%, h: 100%, pad: 16px, gap: 16px) {
        Carousel(
            page <=> page,
            autoplay: 120,
            wrap: true,
            slides: [
            { id: 14u64, label: "Intro" }, { id: 15u64, label: "Details" },
        ],
        )
        button(a11y_label: "Outside", key: "outside", w: 140px, h: 32px)
    }
}
"#;

fn assert_page(ui: &FretTester, current: i64, reading_role: SemanticsRole) {
    assert_eq!(
        control(ui, "carousel").accepted_value().as_i64(),
        Some(current)
    );
    let status = part(ui, "carousel", "status");
    assert_eq!(ui.tree.semantic_node(status).unwrap().role, reading_role);
    assert_eq!(
        ui.tree.text_content(status).unwrap().as_str(),
        format!("{current} / 2"),
    );
    let dots = parts(control(ui, "carousel"), "dot").collect::<Vec<_>>();
    assert_eq!(dots.len(), 2);
    let native = Projection::new(ui);
    for (index, dot) in dots.into_iter().enumerate() {
        assert_eq!(native.node(dot).role(), Role::Button);
        let active = ui
            .tree
            .semantic_node(dot)
            .unwrap()
            .properties
            .and_then(|properties| properties.current);
        assert_eq!(
            active,
            (index as i64 + 1 == current).then_some(AriaCurrent::Page)
        );
    }
}

#[test]
fn carousel_user_pause_stays_parked_through_hover_focus_and_window_blur() {
    let mut ui = mount(CAROUSEL, &[("page", 1_i64.into())]);
    let next = part(&ui, "carousel", "next");
    let outside = node(&ui, "outside");
    let carousel = ui.base.part_owner(next).unwrap().control();
    assert!(matches!(
        timer_wake(&ui),
        WakeDemand::OneShotDeadline { .. }
    ));
    assert!(
        ui.base
            .set_carousel_autoplay_paused(&mut ui.tree, carousel, true)
    );
    let at = center(&ui, next);
    move_pointer(&mut ui, PointerId::Mouse, at, at);
    focus(&mut ui, next);
    for focused in [false, true] {
        ui.dispatch(InputEvent::WindowFocus(focused));
        advance(&mut ui, 300);
        assert_eq!(timer_wake(&ui), WakeDemand::Parked);
        assert!(ui.take_output().actions().is_empty());
    }
    focus(&mut ui, outside);
    let away = center(&ui, outside);
    move_pointer(&mut ui, PointerId::Mouse, at, away);
    advance(&mut ui, 300);
    assert_eq!(ui.base.carousel_autoplay_paused(carousel), Some(true));
    assert_eq!(timer_wake(&ui), WakeDemand::Parked);
    assert!(ui.motion_settlement().settled());
    assert_page(&ui, 1, SemanticsRole::Status);

    assert!(
        ui.base
            .set_carousel_autoplay_paused(&mut ui.tree, carousel, false)
    );
    assert_eq!(ui.base.carousel_autoplay_paused(carousel), Some(false));
    let WakeDemand::OneShotDeadline { deadline_ns } = timer_wake(&ui) else {
        panic!("resume must schedule one deadline")
    };
    assert_eq!(deadline_ns - ui.tree.frame_monotonic_ns(), 120_000_000);
    advance(&mut ui, 119);
    assert!(ui.take_output().actions().is_empty());
    assert_page(&ui, 1, SemanticsRole::Text);
    advance(&mut ui, 1);
    let write = commit(&mut ui, "page", 2_i64.into());
    assert_page(&ui, 1, SemanticsRole::Text);
    accept(&mut ui, &write, 2_i64.into());
    assert_page(&ui, 2, SemanticsRole::Text);
}

const CAROUSEL_SCROLL: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Carousel } from "@fret_ui/app/core"

import { ScrollArea } from "@fret_ui/app/core"

extern page: Int

export component Main() {
    col(w: 100%, h: 100%, pad: 16px, direction: .rtl) {
        ScrollArea(label: "Gallery scroll", w: 330px, h: 200px) {
            col(h: 520px) {
                Carousel(page <=> page, slides: [{ id: 14u64, label: "Intro" }, { id: 15u64, label: "Details" }]) {
                    fill content(slide) {
                        frame(w: 100%, h: 112px) {
                            text(slide.label, hit: .none)
                        }
                    }
                }
                text("Further information")
            }
        }
    }
}
"#;

#[test]
fn rtl_carousel_yields_vertical_touch_to_scroll_and_uses_horizontal_touch_for_pages() {
    let mut ui = mount(CAROUSEL_SCROLL, &[("page", 1_i64.into())]);
    let viewport = part(&ui, "scroll_area", "viewport");
    let slide = parts(control(&ui, "carousel"), "slide")
        .find(|&node| ui.tree.state_attr(node, "data-active") == Some("true"))
        .expect("active carousel slide");
    let start = center(&ui, slide);
    let id = PointerId::Touch(1);
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    assert!(ui.tree.resolved_layout_direction(slide).is_rtl());
    assert!(ui.tree.scroll_limit(viewport)[1] > 0.0);
    ui.dispatch(down.at(id, start));
    let scroll_end = [start[0], start[1] - 48.0];
    move_pointer(&mut ui, id, start, scroll_end);
    assert_eq!(ui.tree.pointer_capture(id).unwrap().target(), viewport);
    ui.dispatch(up.at(id, scroll_end));
    frame(&mut ui);
    assert!(ui.tree.scroll_offset(viewport)[1] > 0.0);
    assert!(ui.take_output().actions().is_empty());
    assert_page(&ui, 1, SemanticsRole::Status);

    assert!(ui.tree.set_scroll_offset(viewport, [0.0, 0.0]));
    frame(&mut ui);
    let start = center(&ui, slide);
    ui.dispatch(down.at(id, start));
    let next = [start[0] + 68.0, start[1]];
    move_pointer(&mut ui, id, start, next);
    ui.dispatch(up.at(id, next));
    frame(&mut ui);
    let write = commit(&mut ui, "page", 2_i64.into());
    accept(&mut ui, &write, 2_i64.into());
    assert_page(&ui, 2, SemanticsRole::Status);
    assert_eq!(ui.tree.scroll_offset(viewport), [0.0, 0.0]);
    assert!(ui.tree.pointer_capture(id).is_none());
}

#[test]
fn disabling_file_dropzone_during_external_hover_blocks_the_drop() {
    let mut ui = mount(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { FileDropzone } from "@fret_ui/app/core"

extern locked: Bool

export component Main() {
    FileDropzone(disabled: locked)
}
"#,
        &[("locked", false.into())],
    );
    let zone = crate::package_fixtures::part(&ui, "target");
    let point = super::center(&ui, zone);
    let paths = vec!["sample.png".into()];
    ui.dispatch(InputEvent::ExternalFileHover {
        paths: paths.clone(),
        point,
    });
    frame(&mut ui);
    assert!(
        ui.tree
            .pseudo_state(zone)
            .contains(fret_core::PseudoState::DRAG_OVER)
    );
    set(&mut ui, "locked", true);
    assert!(
        !ui.tree
            .pseudo_state(zone)
            .contains(fret_core::PseudoState::DRAG_OVER)
    );
    ui.dispatch(InputEvent::ExternalFileDrop {
        paths: paths.clone(),
        point,
    });
    assert!(ui.take_output().actions().is_empty());

    set(&mut ui, "locked", false);
    ui.dispatch(InputEvent::ExternalFileHover {
        paths: paths.clone(),
        point,
    });
    ui.dispatch(InputEvent::ExternalFileDrop {
        paths: paths.clone(),
        point,
    });
    let [
        UiAction::ExternalFileDrop {
            target,
            paths: received,
            ..
        },
    ]: [_; 1] = ui.take_output().into_actions().try_into().unwrap()
    else {
        panic!("the enabled drop must emit exactly one file-list action");
    };
    assert_eq!(target, zone);
    assert_eq!(received, paths);
}

#[test]
fn controlled_collapsible_restores_focus_before_its_contents_stop_painting() {
    let mut ui = mount_at(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Collapsible } from "@fret_ui/app/core"

extern shown: Bool

export component Main() {
    col(w: 100%, gap: 8px) {
        Collapsible(open <=> shown, label: "Settings") {
            button(a11y_label: "Inside", key: "inside", h: 36px)
        }
    }
}
"#,
        &[("shown", true.into())],
        super::SIZE,
        |env| env.reduced_motion = Some(true),
    );
    let trigger = part(&ui, "collapsible", "trigger");
    let inside = node(&ui, "inside");
    focus(&mut ui, inside);
    let native = Projection::new(&ui);
    assert_eq!(native.update.focus, native.id(inside));
    set(&mut ui, "shown", false);
    let native = Projection::new(&ui);
    assert_eq!(native.node(trigger).is_expanded(), Some(false));
    assert_eq!(ui.tree.focused(), Some(trigger));
    assert_eq!(native.update.focus, native.id(trigger));
    assert!(!ui.tree.is_painted(inside));
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn shrinking_pagination_retires_focused_page_and_tabs_to_a_live_destination() {
    let mut ui = mount(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Pagination } from "@fret_ui/app/core"

extern page: Int

extern count: Int

export component Main() {
    Pagination(page <=> page, page_count: count, show_status: true)
}
"#,
        &[("page", 6_i64.into()), ("count", 6_i64.into())],
    );
    let page = |ui: &FretTester, label| {
        one(
            ui,
            Finder::Role(SemanticsRole::Button).and(Finder::Label(label)),
        )
    };
    let removed = page(&ui, "Page 6");
    focus(&mut ui, removed);
    set(&mut ui, "count", 2_i64);
    assert!(ui.tree.kind(removed).is_none());
    assert_ne!(ui.tree.focused(), Some(removed));
    let status = one(&ui, Finder::Role(SemanticsRole::Status));
    assert_eq!(ui.tree.text_content(status).unwrap().as_str(), "2 / 2");
    assert_eq!(
        Projection::new(&ui)
            .node(page(&ui, "Page 2"))
            .aria_current(),
        Some(fret_a11y::accesskit::AriaCurrent::Page)
    );
    press(&mut ui, KeyCode::Tab);
    let recovered = ui.tree.focused().expect("Tab recovers a live page target");
    let native = Projection::new(&ui);
    assert_eq!(native.update.focus, native.id(recovered));
    assert!(!native.node(recovered).is_disabled());
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn manual_navigation_matrix_keeps_selection_during_veto_and_visible_focus() {
    use fret_core::PseudoState;
    let contrast = |a: fret_render::Color, b: fret_render::Color| {
        let l = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b + 0.05;
        l(a).max(l(b)) / l(a).min(l(b))
    };
    #[cfg(feature = "golden")]
    let mut sheet = crate::matrix_capture::Sheet::default();
    use std::fmt::Write as _;
    let mut source = String::from(
        r#"@fret(1)
import { AppTokens, light, dark, high_contrast, Tabs, SegmentedControl } from "@fret_ui/app"
extern picked: RowKey?
"#,
    );
    let mut cases = Vec::new();
    for theme in ["light", "dark", "high_contrast"] {
        for (component, tag, part_name, activate) in [
            ("Tabs", "tabs", "tab", KeyCode::Enter),
            ("SegmentedControl", "radio_group", "item", KeyCode::Space),
        ] {
            let entry = format!("Case{}", cases.len());
            let close = if tag == "tabs" { ",closable:true" } else { "" };
            let title = theme.replace('_', " ");
            writeln!(source, r#"export component {entry}() {{
    col(w:100vw, h:100vh, bg:$AppTokens.surface.base, pad:18dp, gap:12dp, color:$AppTokens.text.primary) @theme(apply:{theme}) {{
        text("{title}  /  {component}", font_weight:600)
        {component}(selected <=> picked, activation:.Manual,items:[{{id:1u64,label:"Design"{close}}},{{id:2u64,label:"Preview"}},{{id:3u64,label:"Inspect"}}])
    }}
}}"#).unwrap();
            cases.push((entry, theme, component, tag, part_name, activate));
        }
    }
    writeln!(
        source,
        r#"export component UnderlineTabs() {{
    col(w:100vw, h:100vh, bg:$AppTokens.surface.base, pad:18dp, gap:12dp, color:$AppTokens.text.primary) @theme(apply:dark) {{
        Tabs(selected <=> picked, activation:.Manual, variant:.Underline, items:[{{id:1u64,label:"Design",closable:true}},{{id:2u64,label:"Preview"}}])
    }}
}}"#
    )
    .unwrap();
    let module = crate::package_fixtures::fixture(&source)
        .compile(fret_base::CONTROL_TAGS)
        .unwrap();
    {
        let mut underline = super::mount_compiled_at(
            std::sync::Arc::clone(&module),
            "UnderlineTabs",
            &[("picked", 1_u64.into())],
            (564., 180.),
            |_| {},
        );
        let marker = part(&underline, "tabs", "indicator");
        assert_eq!(underline.tree.style(marker).unwrap().background.a, 1.);
        assert_eq!(underline.tree.bounds(marker).unwrap().height, 2.);
        let env =
            fret_data::SurfaceEnvironment::new(underline.viewport(), 96., 1.).with_hud_scale(2.);
        underline.set_environment(env);
        frame(&mut underline);
        let marker = part(&underline, "tabs", "indicator");
        assert_eq!(underline.tree.style(marker).unwrap().background.a, 1.);
        assert_eq!(underline.tree.bounds(marker).unwrap().height, 4.);
    }
    for (entry, theme, component, tag, part_name, activate) in cases {
        let scene = || {
            let mut ui = super::mount_compiled_at(
                std::sync::Arc::clone(&module),
                &entry,
                &[("picked", 1_u64.into())],
                (564., 180.),
                |env| env.high_contrast = theme == "high_contrast",
            );
            let mut env =
                fret_data::SurfaceEnvironment::new(ui.viewport(), 96., 1.).with_hud_scale(2.);
            env.high_contrast = theme == "high_contrast";
            if tag == "tabs" {
                // Default Option A Tabs use the Segmented pill variant (no underline indicator).
                let marker = part(&ui, tag, "indicator");
                assert_eq!(ui.tree.bounds(marker).unwrap().height, 0.);
            }
            ui.set_environment(env);
            frame(&mut ui);
            ui
        };
        let mut ui = scene();
        let [first, second, third] = [1, 2, 3].map(|id| keyed_part(&ui, tag, part_name, id));
        let strip = if tag == "tabs" {
            part(&ui, tag, "strip")
        } else {
            control(&ui, tag).node()
        };
        ui.dispatch(InputEvent::WindowFocus(true));
        press(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(first));
        press(&mut ui, KeyCode::Arrow(NavDirection::Right));
        advance(&mut ui, 200);
        assert_eq!(ui.tree.focused(), Some(second));
        assert!(
            ui.tree
                .pseudo_state(second)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        assert!(ui.take_output().actions().is_empty());
        let selection = ui.tree.style(first).unwrap();
        let backdrop = ui.tree.style(strip).unwrap().background;
        let selected = if theme == "high_contrast" {
            let selected = selection.background;
            let border = selection.border_color;
            assert!(selection.border_width >= 1. && border.a == 1.);
            assert!(contrast(border, backdrop) >= 3., "{theme} {component}");
            assert!(contrast(selected, backdrop) >= 3.);
            selected
        } else {
            let (raised, primary) = match theme {
                "light" => ("#ffffff", "#0a0a0a"),
                "dark" => ("#323232", "#fafafa"),
                _ => unreachable!(),
            };
            let pill_style = ui
                .tree
                .children(first)
                .iter()
                .filter_map(|&child| ui.tree.style(child))
                .find(|style| {
                    style.display != fret_core::layout::Display::None && style.background.a > 0.
                })
                .unwrap_or_else(|| selection.clone());
            let selected = pill_style.background;
            let border = pill_style.border_color;
            assert_eq!(selected, fret_render::Color::from_hex(raised).unwrap());
            assert_eq!(
                selection.text_color,
                fret_render::Color::from_hex(primary).unwrap()
            );
            assert_ne!(selected, backdrop);
            assert!(pill_style.border_width >= 1. && border.a > 0.);
            assert!(
                pill_style.decoration.as_ref().is_some_and(|d| d
                    .shadows
                    .iter()
                    .any(|s| !s.inset() && s.color().a > 0. && s.blur() > 0.)),
                "{theme} {component} selected pill should carry elevation shadow"
            );
            if tag == "tabs" {
                assert_ne!(
                    selection.text_color,
                    ui.tree.style(second).unwrap().text_color
                );
            }
            selected
        };
        assert!(contrast(selected, selection.text_color) >= 4.5);
        assert!(contrast(ui.tree.style(second).unwrap().border_color, backdrop) >= 3.0);
        let ring = ui.tree.style(second).unwrap().decoration.unwrap();
        assert!(ring.ring_width >= 2. && ring.ring_color.a > 0.);
        if theme == "high_contrast" {
            assert!(contrast(ring.ring_color, backdrop) >= 3.);
        }
        let at = center(&ui, third);
        move_pointer(&mut ui, PointerId::Mouse, [0., 0.], at);
        advance(&mut ui, 150);
        let hover = ui.tree.style(third).unwrap().background;
        assert_ne!(selected, hover);
        assert!(contrast(hover, ui.tree.style(third).unwrap().text_color) >= 4.5);
        assert_ne!(ui.tree.style(second).unwrap().background, hover);
        #[cfg(feature = "golden")]
        sheet.push(&mut ui);
        press(&mut ui, activate);
        let edit = commit(&mut ui, "picked", 2_u64.into());
        advance(&mut ui, 150);
        assert_eq!(control(&ui, tag).accepted_value(), &1_u64.into());
        super::reject(&mut ui, &edit);
        press(&mut ui, KeyCode::Arrow(NavDirection::Right));
        assert_eq!(ui.tree.focused(), Some(third));
        assert_eq!(control(&ui, tag).accepted_value(), &1_u64.into());
        // Isolate pressed feedback from the validation border left by a host veto.
        let mut ui = scene();
        advance(&mut ui, 200);
        let third = keyed_part(&ui, tag, part_name, 3);
        let at = center(&ui, third);
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, at));
        frame(&mut ui);
        let pressed = ui.tree.style(third).unwrap().background;
        // Unselected items expose the tray as they move down on press.
        let backdrop = premultiply_rgba(backdrop);
        let surface = |fill| composite_premul(premultiply_rgba(fill), backdrop);
        assert_ne!(surface(pressed), surface(hover));
        assert_ne!(surface(pressed), surface(selected));
        assert!(
            wcag_contrast_premul(
                premultiply_rgba(ui.tree.style(third).unwrap().text_color),
                premultiply_rgba(pressed),
                backdrop,
            ) >= 4.5
        );
        #[cfg(feature = "golden")]
        sheet.push(&mut ui);
        let mut ui = scene();
        advance(&mut ui, 200);
        let first = keyed_part(&ui, tag, part_name, 1);
        let at = center(&ui, first);
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, at));
        frame(&mut ui);
        let marker = if tag == "tabs" {
            PseudoState::SELECTED
        } else {
            PseudoState::CHECKED
        };
        assert!(
            ui.tree
                .pseudo_state(first)
                .contains(marker | PseudoState::ACTIVE)
        );
        let style = ui.tree.style(first).unwrap();
        assert_ne!(style.background, selected);
        if tag != "tabs" {
            assert_ne!(style.background, pressed);
        }
        if theme == "high_contrast" {
            assert!(
                contrast(style.border_color, style.background) >= 3.,
                "{theme} {component} pressed border {:?} against {:?}",
                style.border_color,
                style.background,
            );
        }
        assert!(contrast(style.background, style.text_color) >= 4.5);
        #[cfg(feature = "golden")]
        sheet.push(&mut ui);
        if tag == "tabs" {
            let mut ui = scene();
            let close = keyed_part(&ui, tag, "close", 1);
            let icon = ui.tree.find_by_key(close, "close_icon").unwrap();
            let at = center(&ui, close);
            move_pointer(&mut ui, PointerId::Mouse, [0., 0.], at);
            advance(&mut ui, 150);
            for state in [PseudoState::HOVERED, PseudoState::ACTIVE] {
                if state == PseudoState::ACTIVE {
                    ui.dispatch(
                        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, at),
                    );
                    frame(&mut ui);
                }
                assert!(ui.tree.pseudo_state(close).contains(state));
                let bg = ui.tree.style(close).unwrap().background;
                let ink = ui.tree.node_foreground(icon);
                assert_eq!(ink, ui.tree.node_foreground(close));
                assert!(
                    bg.a > 0. && contrast(ink, bg) >= 3.,
                    "{theme} {state:?} {ink:?} {bg:?}"
                );
                #[cfg(feature = "golden")]
                sheet.push(&mut ui);
            }
        }
    }
    #[cfg(feature = "golden")]
    sheet.save("tabs-segmented-t18.png", 4);
}

fn premultiply_rgba(color: fret_render::Color) -> [f32; 4] {
    [
        color.r * color.a,
        color.g * color.a,
        color.b * color.a,
        color.a,
    ]
}

/// Porter-Duff source-over for premultiplied linear RGBA samples.
fn composite_premul(src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
    let inv = 1.0 - src[3];
    [
        src[0] + dst[0] * inv,
        src[1] + dst[1] * inv,
        src[2] + dst[2] * inv,
        src[3] + dst[3] * inv,
    ]
}

/// `UiTree::motion_sample` returns premultiplied linear RGBA; `Color` fallbacks are straight linear RGBA.
fn sample_motion_premul(
    ui: &mut FretTester,
    id: NodeId,
    prop: fret_core::behaviors::MotionProperty,
    fallback: fret_render::Color,
) -> [f32; 4] {
    ui.tree
        .motion_sample(id, prop)
        .unwrap_or_else(|| premultiply_rgba(fallback))
}

fn wcag_contrast_premul(fg: [f32; 4], bg: [f32; 4], backdrop: [f32; 4]) -> f32 {
    let surface = composite_premul(bg, backdrop);
    let ink = composite_premul(fg, surface);
    let lum = |c: [f32; 4]| {
        let (r, g, b) = if c[3] > 0.0 {
            (c[0] / c[3], c[1] / c[3], c[2] / c[3])
        } else {
            (0.0, 0.0, 0.0)
        };
        0.2126_f32 * r + 0.7152_f32 * g + 0.0722_f32 * b
    };
    let lf = lum(ink);
    let lb = lum(surface);
    (lf.max(lb) + 0.05) / (lf.min(lb) + 0.05)
}

#[cfg(feature = "cpu-golden")]
fn maybe_capture_frame(
    renderer: &mut fret_test::golden::CpuGoldenRenderer,
    ui: &FretTester,
    name: &str,
) {
    if let Some(dir) = std::env::var_os("FRET_P31_CAPTURE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        renderer
            .capture(ui)
            .unwrap()
            .image()
            .save_png(&file)
            .unwrap();
    }
}

#[test]
fn selected_transition_preserves_midframe_contrast() {
    use fret_core::{PseudoState, behaviors::MotionProperty};
    use std::time::Duration;

    // Guard against double-multiplying premultiplied motion samples:
    // opaque white over premultiplied 30%-alpha white over opaque black is 1.05 / 0.35 = 3.00:1 (not 7.50:1).
    let translucent_ratio = wcag_contrast_premul(
        [1.0, 1.0, 1.0, 1.0],
        [0.3, 0.3, 0.3, 0.3],
        [0.0, 0.0, 0.0, 1.0],
    );
    assert!(
        (translucent_ratio - 3.0).abs() < 1e-4,
        "expected premultiplied contrast ~3.00:1, got {translucent_ratio:.4}"
    );
    assert_eq!(
        premultiply_rgba(fret_render::Color {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.3,
        }),
        [0.3, 0.3, 0.3, 0.3]
    );

    const SAMPLES_MS: [u64; 9] = [0, 8, 16, 24, 32, 40, 56, 80, 120];
    const CAPTURE_MS: [u64; 4] = [0, 16, 40, 80];
    const THEMES: [&str; 3] = ["light", "dark", "high_contrast"];

    #[cfg(feature = "cpu-golden")]
    let mut renderer = fret_test::golden::CpuGoldenRenderer::default();
    let mut dips = Vec::new();
    let mut tab_seg_samples = 0usize;
    let mut tab_seg_min = f32::INFINITY;

    // 1. Tabs and SegmentedControl: 3 themes x 2 components x 9 timestamps x 2 labels = 108 samples.
    for theme in THEMES {
        for (component, tag, part_name) in [
            ("Tabs", "tabs", "tab"),
            ("SegmentedControl", "radio_group", "item"),
        ] {
            let source = r#"@fret(1)
import { AppTokens, THEME, COMPONENT } from "@fret_ui/app"
extern picked: RowKey?
export component Main() {
    col(key: "root_surface", w: 100vw, h: 100vh, bg: $AppTokens.surface.base, pad: 18dp, color: $AppTokens.text.primary) @theme(apply: THEME) {
        COMPONENT(selected <=> picked, activation: .Manual, items: [{id: 1u64, label: "Design"}, {id: 2u64, label: "Preview"}, {id: 3u64, label: "Inspect"}])
    }
}"#
            .replace("THEME", theme)
            .replace("COMPONENT", component);
            let mut ui = mount_at(&source, &[("picked", 1_u64.into())], (380.0, 84.0), |env| {
                env.high_contrast = theme == "high_contrast";
            });
            advance(&mut ui, 200);
            let old = keyed_part(&ui, tag, part_name, 1);
            let new = keyed_part(&ui, tag, part_name, 2);
            let root_surface = ui.tree.find_by_key(ui.root(), "root_surface").unwrap();
            let strip = if tag == "tabs" {
                part(&ui, tag, "strip")
            } else {
                control(&ui, tag).node()
            };
            let backdrop = composite_premul(
                premultiply_rgba(ui.tree.style(strip).unwrap().background),
                premultiply_rgba(ui.tree.style(root_surface).unwrap().background),
            );
            assert!(
                backdrop[3] >= 0.999,
                "{theme} {component} backdrop not opaque: {backdrop:?}"
            );
            let path = ui.store.path("picked");
            assert!(ui.store.set(path, 2_u64.into()));
            let mut elapsed = 0_u64;
            for ms in SAMPLES_MS {
                ui.pump(Duration::from_millis(ms - elapsed)).unwrap();
                elapsed = ms;
                if ms == 0 {
                    let marker = if tag == "tabs" {
                        PseudoState::SELECTED
                    } else {
                        PseudoState::CHECKED
                    };
                    assert!(
                        !ui.tree.pseudo_state(old).contains(marker),
                        "{theme} {component}: old item still held {marker:?} at 0ms"
                    );
                    assert!(
                        ui.tree.pseudo_state(new).contains(marker),
                        "{theme} {component}: new item missing {marker:?} at 0ms"
                    );
                }
                #[cfg(feature = "cpu-golden")]
                if CAPTURE_MS.contains(&ms) {
                    maybe_capture_frame(
                        &mut renderer,
                        &ui,
                        &format!("{theme}-{component}-{ms:03}ms.png"),
                    );
                }
                for (side, item) in [("old", old), ("new", new)] {
                    let (bg_fallback, fg_fallback) = {
                        let style = ui.tree.style(item).unwrap();
                        (style.background, style.text_color)
                    };
                    let bg = sample_motion_premul(
                        &mut ui,
                        item,
                        MotionProperty::Background,
                        bg_fallback,
                    );
                    let fg =
                        sample_motion_premul(&mut ui, item, MotionProperty::TextColor, fg_fallback);
                    let ratio = wcag_contrast_premul(fg, bg, backdrop);
                    tab_seg_samples += 1;
                    tab_seg_min = tab_seg_min.min(ratio);
                    if ratio < 4.5 {
                        dips.push(format!("{theme}/{component}/{side}@{ms}ms={ratio:.2}"));
                    }
                }
            }
        }
    }
    assert_eq!(tab_seg_samples, 108);

    // 2. ButtonSurfaceSkin variant switches (Solid <-> Outline / Secondary, DestructiveSolid <-> Destructive).
    let mut button_samples = 0usize;
    let mut button_min = f32::INFINITY;
    let transitions = [
        ("Solid_to_Outline", "Outline"),
        ("Outline_to_Solid", "Solid"),
        ("Solid_to_Secondary", "Secondary"),
        ("Secondary_to_Solid", "Solid"),
        ("Solid_to_DestructiveSolid", "DestructiveSolid"),
        ("DestructiveSolid_to_Destructive", "Destructive"),
        ("Destructive_to_DestructiveSolid", "DestructiveSolid"),
    ];
    for theme in THEMES {
        let source = r#"@fret(1)
import { AppTokens, THEME, Button } from "@fret_ui/app"
extern mode: String
export component Main() {
    col(key: "root_surface", w: 100vw, h: 100vh, bg: $AppTokens.surface.base, pad: 18dp, color: $AppTokens.text.primary) @theme(apply: THEME) {
        Button(
            label: "Save changes",
            variant: match mode {
                "Outline" => .Outline,
                "Secondary" => .Secondary,
                "Destructive" => .Destructive,
                "DestructiveSolid" => .DestructiveSolid,
                _ => .Solid,
            },
        )
    }
}"#
        .replace("THEME", theme);
        let mut ui = mount_at(&source, &[("mode", "Solid".into())], (220.0, 84.0), |env| {
            env.high_contrast = theme == "high_contrast";
        });
        advance(&mut ui, 200);
        let root_surface = ui.tree.find_by_key(ui.root(), "root_surface").unwrap();
        let backdrop = premultiply_rgba(ui.tree.style(root_surface).unwrap().background);
        assert!(
            backdrop[3] >= 0.999,
            "{theme} Button backdrop not opaque: {backdrop:?}"
        );
        let btn = ui.tree.find_by_key(ui.root(), "button").unwrap();
        let content = ui.tree.find_by_key(btn, "button_content").unwrap();
        let label_leaf = *ui
            .tree
            .children(content)
            .iter()
            .find(|&&child| ui.tree.text_content(child).is_some())
            .expect("button label text leaf");

        for (step, next_mode) in transitions {
            let path = ui.store.path("mode");
            assert!(ui.store.set(path, next_mode.into()));
            let mut elapsed = 0_u64;
            for ms in SAMPLES_MS {
                ui.pump(Duration::from_millis(ms - elapsed)).unwrap();
                elapsed = ms;
                #[cfg(feature = "cpu-golden")]
                if CAPTURE_MS.contains(&ms)
                    && matches!(step, "Solid_to_Outline" | "DestructiveSolid_to_Destructive")
                {
                    maybe_capture_frame(
                        &mut renderer,
                        &ui,
                        &format!("{theme}-Button-{step}-{ms:03}ms.png"),
                    );
                }
                let btn_bg = ui.tree.style(btn).unwrap().background;
                let bg = sample_motion_premul(&mut ui, btn, MotionProperty::Background, btn_bg);
                for (target_name, target) in [("surface", btn), ("label", label_leaf)] {
                    let fg_fallback = ui.tree.style(target).unwrap().text_color;
                    let fg = sample_motion_premul(
                        &mut ui,
                        target,
                        MotionProperty::TextColor,
                        fg_fallback,
                    );
                    let ratio = wcag_contrast_premul(fg, bg, backdrop);
                    button_samples += 1;
                    button_min = button_min.min(ratio);
                    if ratio < 4.5 {
                        dips.push(format!(
                            "{theme}/Button/{step}/{target_name}@{ms}ms={ratio:.2}"
                        ));
                    }
                }
            }
        }
    }

    // 3. CalendarDaySkin selection switch (inline `when solid` flips `bg` + `text.on_selection`).
    let mut calendar_samples = 0usize;
    let mut calendar_min = f32::INFINITY;
    for theme in THEMES {
        let source = r#"@fret(1)
import { AppTokens, THEME, Calendar } from "@fret_ui/app"
extern picked: String
export component Main() {
    col(key: "root_surface", w: 100vw, h: 100vh, bg: $AppTokens.surface.base, pad: 12dp, color: $AppTokens.text.primary) @theme(apply: THEME) {
        Calendar(view: {
            month: "2026-05",
            label: "May 2026",
            weekdays: [{short: "M", full: "Monday"}, {short: "T", full: "Tuesday"}],
            rows: [{
                key: "w1",
                cells: [
                    {date: "2026-05-01", column: 0, day: "1", label: "May 1", is_selected: picked == "2026-05-01"},
                    {date: "2026-05-02", column: 1, day: "2", label: "May 2", is_selected: picked == "2026-05-02"},
                ],
            }],
        })
    }
}"#
        .replace("THEME", theme);
        let blueprint = crate::package_fixtures::fixture(&source);
        let mut store = fret_data::DataStore::new();
        let path = store.path("picked");
        let _ = store.set(path, "2026-05-01".into());
        let mut env = fret_data::SurfaceEnvironment::new(
            fret_core::layout::ViewportMetrics::new([320.0, 200.0]),
            96.0,
            1.0,
        );
        env.high_contrast = theme == "high_contrast";
        let mut ui = FretTester::mount_with_options(
            blueprint,
            "Main",
            (320.0, 200.0),
            &fret_tooling::standard_tags(),
            store,
            fret_data::patch::MountOptions::default().with(|options| {
                options.environment = fret_data::patch::EnvironmentScope::Initial(env)
            }),
        )
        .unwrap();
        ui.set_viewport(env.viewport);
        frame(&mut ui);
        advance(&mut ui, 200);
        let day1 = one(&ui, Finder::Label("May 1"));
        let day2 = one(&ui, Finder::Label("May 2"));
        let root_surface = ui.tree.find_by_key(ui.root(), "root_surface").unwrap();
        let mut backdrop = [0.0_f32; 4];
        let mut ancestors = Vec::new();
        let mut cur = ui.tree.parent(day1);
        while let Some(a) = cur {
            ancestors.push(a);
            if a == root_surface {
                break;
            }
            cur = ui.tree.parent(a);
        }
        for a in ancestors.into_iter().rev() {
            backdrop = composite_premul(
                premultiply_rgba(ui.tree.style(a).unwrap().background),
                backdrop,
            );
        }
        assert!(
            backdrop[3] >= 0.999,
            "{theme} Calendar backdrop not opaque: {backdrop:?}"
        );
        let path = ui.store.path("picked");
        assert!(ui.store.set(path, "2026-05-02".into()));
        let mut elapsed = 0_u64;
        for ms in SAMPLES_MS {
            ui.pump(Duration::from_millis(ms - elapsed)).unwrap();
            elapsed = ms;
            if ms == 0 {
                assert!(
                    !ui.tree.pseudo_state(day1).contains(PseudoState::SELECTED),
                    "{theme} Calendar: old day still selected at 0ms"
                );
                assert!(
                    ui.tree.pseudo_state(day2).contains(PseudoState::SELECTED),
                    "{theme} Calendar: new day not selected at 0ms"
                );
            }
            #[cfg(feature = "cpu-golden")]
            if CAPTURE_MS.contains(&ms) {
                maybe_capture_frame(
                    &mut renderer,
                    &ui,
                    &format!("{theme}-Calendar-{ms:03}ms.png"),
                );
            }
            for (side, item) in [("old", day1), ("new", day2)] {
                let (bg_fallback, fg_fallback) = {
                    let style = ui.tree.style(item).unwrap();
                    (style.background, style.text_color)
                };
                let bg =
                    sample_motion_premul(&mut ui, item, MotionProperty::Background, bg_fallback);
                let fg =
                    sample_motion_premul(&mut ui, item, MotionProperty::TextColor, fg_fallback);
                let ratio = wcag_contrast_premul(fg, bg, backdrop);
                calendar_samples += 1;
                calendar_min = calendar_min.min(ratio);
                if ratio < 4.5 {
                    dips.push(format!("{theme}/Calendar/{side}@{ms}ms={ratio:.2}"));
                }
            }
        }
    }
    assert_eq!(button_samples, 378);
    assert_eq!(calendar_samples, 54);

    if std::env::var_os("FRET_P31_CAPTURE_DIR").is_some() {
        eprintln!(
            "p31-b-contrast: tabs_segmented={tab_seg_samples} min={tab_seg_min:.2}, button={button_samples} min={button_min:.2}, calendar={calendar_samples} min={calendar_min:.2}"
        );
    }
    assert!(
        dips.is_empty(),
        "mid-frame contrast below 4.5:1 ({} failure(s)): {dips:?}",
        dips.len()
    );
}

#[test]
fn tabs_forward_lock_close_width_lifecycle_and_fallback() {
    let ui = mount(
        r#"@fret(1)
import { Tabs } from "@fret_ui/app/core"
extern picked: RowKey?
export component Main() {
    col(w: 100%, h: 100%, pad: 8px) {
        Tabs(
            selected <=> picked,
            lock_close_width: true,
            keep_lifecycle: .Release,
            selection_fallback: .Recent,
            items: [
                { id: 1u64, label: "First", closable: true, content: "One" },
                { id: 2u64, label: "Second", closable: true, content: "Two" },
            ],
        )
    }
}"#,
        &[("picked", 1u64.into())],
    );
    let root = node(&ui, "tabs");
    let mounted = ui.mounted().unwrap();
    assert_eq!(
        mounted.active_prop(&ui.store, root, "lock-close-width"),
        Some(fret_data::UiValue::Bool(true))
    );
    assert_eq!(
        mounted
            .active_prop(&ui.store, root, "keep-lifecycle")
            .and_then(|v| v.as_str().map(str::to_owned)),
        Some("release".to_owned())
    );
    assert_eq!(
        mounted
            .active_prop(&ui.store, root, "selection-fallback")
            .and_then(|v| v.as_str().map(str::to_owned)),
        Some("recent".to_owned())
    );
}
