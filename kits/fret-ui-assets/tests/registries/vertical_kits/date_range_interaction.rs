use fret_core::{Direction, KeyCode, Modifiers, NavDirection, NodeId};
use fret_datetime::{
    CalendarJump, CalendarSelection, CalendarView, DatePreset, DateRange,
    mount::{CalendarTarget, DateTimeMount},
};
use fret_render::Rect;

use crate::date_range::{DateRangeScene, feb, march, part};

use super::{click, press};

fn bounds(scene: &DateRangeScene, node: NodeId) -> Rect {
    scene.ui.tree.visual_bounds(node).unwrap()
}

fn month_bounds(scene: &DateRangeScene, binding: &DateTimeMount) -> [Rect; 2] {
    let grid = part(binding, "grid");
    let &[february, march] = scene.ui.tree.children(grid) else {
        panic!("expected two month panes")
    };
    [bounds(scene, february), bounds(scene, march)]
}

#[test]
fn app_calendar_wraps_two_months_inside_a_narrow_viewport() {
    for (size, scale, direction, wide) in [
        ([800, 730], 1.0, Direction::Ltr, true),
        ([800, 730], 1.0, Direction::Rtl, true),
        ([360, 920], 1.0, Direction::Ltr, false),
        ([420, 1050], 2.0, Direction::Ltr, false),
    ] {
        let scene = DateRangeScene::new(size, "light", direction, scale, false);
        let [first, second] = month_bounds(&scene, &scene.standalone);
        for pane in [first, second] {
            assert!(pane.width > 0.0 && pane.height > 0.0, "{pane:?}");
            assert!(
                pane.x >= 0.0 && pane.x + pane.width <= size[0] as f32,
                "{pane:?}"
            );
        }
        if wide {
            assert!((first.y - second.y).abs() <= 1.0, "{first:?} {second:?}");
            if direction == Direction::Ltr {
                assert!(first.x + first.width <= second.x, "{first:?} {second:?}");
            } else {
                assert!(second.x + second.width <= first.x, "{first:?} {second:?}");
            }
        } else {
            assert!(first.y + first.height <= second.y, "{first:?} {second:?}");
            assert!(second.y + second.height <= size[1] as f32, "{second:?}");
        }
    }
}

fn click_popup(scene: &mut DateRangeScene, node: NodeId) -> CalendarTarget {
    assert_eq!(click(&mut scene.ui, node), Some(node));
    scene
        .ui
        .with_mount(|tree, store, _, mounted| {
            scene
                .popup
                .calendar_target(tree, store, mounted, node)
                .unwrap()
        })
        .unwrap()
}

#[test]
fn app_date_picker_jump_escape_restores_the_invoker_and_keeps_the_popup_open() {
    let mut scene = DateRangeScene::new([800, 730], "light", Direction::Ltr, 1.0, true);
    let value = scene.picker.value();
    let grid = part(&scene.popup, "grid");
    for (part_name, kind, mode) in [
        ("month_jump", CalendarJump::Month, CalendarView::Month),
        ("year_jump", CalendarJump::Year, CalendarView::Year),
    ] {
        let trigger = part(&scene.popup, part_name);
        let target = click_popup(&mut scene, trigger);
        assert_eq!(target, CalendarTarget::Jump(kind));
        assert!(target.activate_picker(&mut scene.picker).handled);
        assert_eq!(scene.picker.calendar().view(), mode);
        scene.refresh();
        assert_eq!(scene.ui.tree.focused(), Some(grid));
        let active = scene
            .ui
            .tree
            .semantic_node(grid)
            .unwrap()
            .active_descendant
            .expect("jump grid has an active period");
        let expected = match kind {
            CalendarJump::Month => "February",
            CalendarJump::Year => "2024",
        };
        assert_eq!(
            scene
                .ui
                .tree
                .semantic_node(active)
                .unwrap()
                .label
                .as_deref(),
            Some(expected)
        );
        let arrow = KeyCode::Arrow(NavDirection::Right);
        assert_eq!(
            press(&mut scene.ui, arrow.clone(), Modifiers::default()).target,
            Some(grid)
        );
        assert!(
            scene
                .picker
                .handle_calendar_key(&arrow, Modifiers::default(), false)
                .handled
        );
        press(&mut scene.ui, KeyCode::Escape, Modifiers::default());
        assert!(scene.ui.tree.drain_dismiss_attempts().next().is_none());
        assert!(
            scene
                .picker
                .handle_calendar_key(&KeyCode::Escape, Modifiers::default(), false)
                .handled
        );
        scene.refresh();
        assert_eq!(scene.picker.calendar().view(), CalendarView::Day);
        assert_eq!(scene.ui.tree.focused(), Some(trigger));
        assert!(scene.picker.is_open());
        assert_eq!(scene.picker.value(), value);
    }

    let trigger = part(&scene.popup, "month_jump");
    click_popup(&mut scene, trigger).activate_picker(&mut scene.picker);
    scene.refresh();
    for code in [KeyCode::Arrow(NavDirection::Right), KeyCode::Enter] {
        assert_eq!(
            press(&mut scene.ui, code.clone(), Modifiers::default()).target,
            Some(grid)
        );
        assert!(
            scene
                .picker
                .handle_calendar_key(&code, Modifiers::default(), false)
                .handled
        );
    }
    scene.refresh();
    assert_eq!(scene.picker.calendar().month(), march(1));
    assert_eq!(scene.picker.value(), value);
    assert_eq!(scene.ui.tree.focused(), Some(trigger));
}

#[test]
fn app_date_picker_presets_activate_against_injected_today() {
    let mut scene = DateRangeScene::new([800, 730], "light", Direction::Ltr, 1.0, true);
    let last_week = part(&scene.popup, "preset_last_7_days");
    for (locale, expected) in [("fr", "7 derniers jours"), ("de", "Letzte 7 Tage")] {
        scene
            .ui
            .store
            .set_system_locale(Some(locale), Direction::Ltr);
        scene.refresh();
        let label = scene.ui.tree.semantic_node(last_week).unwrap().label;
        assert_eq!(label.as_deref(), Some(expected));
    }
    assert_eq!(
        click_popup(&mut scene, last_week),
        CalendarTarget::Preset(DatePreset::Last7Days)
    );
    CalendarTarget::Preset(DatePreset::Last7Days).activate_picker(&mut scene.picker);
    scene.refresh();
    assert_eq!(
        scene.picker.value(),
        CalendarSelection::Range(DateRange::new(feb(23), feb(29)))
    );
    assert!(!scene.picker.is_open());
}

#[test]
fn app_date_picker_places_presets_beside_the_calendar_in_both_directions() {
    for direction in [Direction::Ltr, Direction::Rtl] {
        let scene = DateRangeScene::new([800, 730], "light", direction, 1.0, true);
        let [first, second] = month_bounds(&scene, &scene.popup);
        assert!((first.y - second.y).abs() <= 1.0, "{first:?} {second:?}");
        let today = bounds(&scene, part(&scene.popup, "preset_today"));
        let quarter = bounds(&scene, part(&scene.popup, "preset_this_quarter"));
        let divider = bounds(&scene, preset_divider(&scene));
        let overlaps_month =
            |rect: Rect| rect.y < first.y + first.height && rect.y + rect.height > first.y;
        assert!(
            overlaps_month(quarter) && overlaps_month(divider),
            "{today:?} {quarter:?} {divider:?} {first:?}"
        );
        assert!(
            (divider.width - 1.0).abs() < 0.1
                && divider.height >= quarter.y + quarter.height - today.y,
            "{divider:?}"
        );
        if direction == Direction::Ltr {
            assert!(
                today.x + today.width <= divider.x && divider.x + divider.width <= first.x,
                "{today:?} {divider:?} {first:?}"
            );
        } else {
            assert!(
                first.x + first.width <= divider.x && divider.x + divider.width <= today.x,
                "{today:?} {divider:?} {first:?}"
            );
        }
    }
}

fn preset_divider(scene: &DateRangeScene) -> NodeId {
    scene
        .ui
        .tree
        .find_by_key(scene.popup.parts().root(), "date_preset_divider")
        .unwrap()
}

#[test]
fn app_date_picker_stacks_presets_and_months_in_a_narrow_popup() {
    for (size, scale, wrapped_months) in [([360, 1040], 1.0, true), ([1200, 1100], 2.0, false)] {
        let scene = DateRangeScene::new(size, "light", Direction::Ltr, scale, true);
        assert!(!scene.ui.tree.is_painted(preset_divider(&scene)));
        let dialog = bounds(&scene, part(&scene.date, "dialog"));
        let presets = bounds(&scene, part(&scene.popup, "preset_this_quarter"));
        let [first, second] = month_bounds(&scene, &scene.popup);
        assert!(
            presets.y + presets.height <= first.y,
            "{presets:?} {first:?}"
        );
        if wrapped_months {
            assert!(first.y + first.height <= second.y, "{first:?} {second:?}");
        } else {
            assert!((first.y - second.y).abs() <= 1.0, "{first:?} {second:?}");
        }
        for pane in [presets, first, second] {
            assert!(
                pane.x >= dialog.x && pane.x + pane.width <= dialog.x + dialog.width,
                "{pane:?} {dialog:?}"
            );
            assert!(
                pane.y >= dialog.y && pane.y + pane.height <= dialog.y + dialog.height,
                "{pane:?} {dialog:?}"
            );
        }
    }
}

#[test]
fn app_calendar_range_bands_break_at_disabled_days_and_keep_the_today_mark() {
    let mut scene = DateRangeScene::new([800, 730], "high_contrast", Direction::Ltr, 1.0, false);
    let [start, middle, disabled, today] =
        [26, 27, 28, 29].map(|date| scene.calendar_day(feb(date), false));
    let style = |scene: &DateRangeScene, node| scene.ui.tree.style(node).unwrap();
    assert_ne!(
        style(&scene, middle).background,
        style(&scene, disabled).background
    );
    assert_eq!(
        style(&scene, start).background,
        style(&scene, middle).background
    );
    assert_eq!(
        style(&scene, today).background,
        style(&scene, middle).background
    );
    assert!(scene.ui.tree.find_by_key(today, "today_mark").is_some());

    scene
        .calendar
        .set_selection(CalendarSelection::RangePending(feb(26)));
    scene.calendar.hover_date(Some(march(8)));
    scene.refresh();
    assert_ne!(
        style(&scene, middle).background,
        style(&scene, disabled).background
    );

    scene
        .calendar
        .set_selection(CalendarSelection::Range(DateRange::new(feb(29), feb(29))));
    scene.refresh();
    let mark = scene.ui.tree.find_by_key(today, "today_mark").unwrap();
    assert!(scene.ui.tree.is_painted(mark));
    let cap = scene.ui.tree.find_by_key(today, "calendar_cap").unwrap();
    assert!(scene.ui.tree.is_painted(cap));
    assert_ne!(
        style(&scene, cap).background,
        style(&scene, mark).background
    );
}
