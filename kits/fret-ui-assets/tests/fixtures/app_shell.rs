use std::time::Duration;

use fret_core::{ShortcutPlatform, layout::Direction};
use fret_data::DataStore;
use fret_datetime::{
    CalendarLocaleLabels, CalendarSelection, CalendarState, Date, DateFormatSpec, DatePickerState,
    mount::{publish_calendar, publish_date_picker},
};
use fret_test::FretTester;

use crate::craft_harness::SceneBuilder;

pub const SIZE: [u32; 2] = [900, 440];

const SOURCE: &str = r#"@fret(1)
import { AppShellPreview } from "@fret_ui/stories/app/app_shell.fret"
import { light, dark, high_contrast } from "@fret_ui/app"

extern rail: Bool
extern preferred_width: Number

export component Scene() {
    frame(w: 100vw, h: 100vh) @theme(apply: THEME) {
        AppShellPreview(collapsed <=> rail, expanded_width <=> preferred_width)
    }
}
"#;

pub fn mount(
    theme: &str,
    direction: Direction,
    scale: f32,
    collapsed: bool,
    platform: ShortcutPlatform,
) -> FretTester {
    let mut store = DataStore::new();
    let rail = store.path("rail");
    let width = store.path("preferred_width");
    assert!(store.set(rail, collapsed.into()));
    assert!(store.set(width, 204.0.into()));
    let release = Date::new(2026, 12, 18).unwrap();
    let mut calendar = CalendarState::new(release, Default::default());
    assert!(calendar.set_selection(CalendarSelection::Single(release)));
    let picker = DatePickerState::new(calendar, DateFormatSpec::MDY);
    let date_path = store.path("workbench.release_date");
    let calendar_path = store.path("workbench.release_calendar");
    publish_date_picker(&mut store, date_path, &picker);
    publish_calendar(
        &mut store,
        calendar_path,
        picker.calendar(),
        &CalendarLocaleLabels::default(),
    );
    let mut ui = SceneBuilder::new(&SOURCE.replace("THEME", theme), SIZE)
        .store(store)
        .direction(direction)
        .font_scale(scale)
        .high_contrast(theme == "high_contrast")
        .mount();
    ui.tree.set_shortcut_platform(platform);
    ui.pump(Duration::ZERO).unwrap();
    ui
}

#[test]
fn high_contrast_current_item_distinguishes_hover_press_and_keyboard_focus() {
    use crate::craft_harness::{color_contrast, key_down, only, required_bounds};
    use fret_core::{
        KeyCode, PointerButton, PointerId, SeatId, input::PointerPhase, semantics::SemanticsRole,
    };
    use fret_test::Finder;

    let mut ui = mount(
        "high_contrast",
        Direction::Ltr,
        1.0,
        false,
        ShortcutPlatform::Control,
    );
    let finder = Finder::Role(SemanticsRole::Button).and(Finder::Label("Project files"));
    let item = only(&ui, &finder);
    let rest = ui.tree.style(item).unwrap();
    ui.hover(&finder, true).unwrap();
    ui.pump(Duration::from_millis(120)).unwrap();
    let hover = ui.tree.style(item).unwrap();
    assert_eq!(rest.background, hover.background);
    assert_ne!(rest.border_color, hover.border_color);
    for state in [&rest, &hover] {
        assert!(color_contrast(state.border_color, state.background) >= 3.0);
        assert!(
            state
                .decoration
                .as_ref()
                .is_none_or(|paint| paint.ring_width == 0.0)
        );
    }
    let rect = required_bounds(&ui, item);
    let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    ui.pump(Duration::ZERO).unwrap();
    assert_ne!(ui.tree.style(item).unwrap().background, hover.background);
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    key_down(&mut ui, KeyCode::Tab);
    assert!(
        ui.tree
            .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, item)
    );
    ui.pump(Duration::from_millis(120)).unwrap();
    let focused = ui.tree.style(item).unwrap();
    let ring = focused.decoration.expect("current item focus ring");
    assert!(ring.ring_width >= 2.0);
    assert_ne!(ring.ring_color, hover.border_color);
    assert_ne!(ring.ring_color, rest.border_color);
    assert!(color_contrast(ring.ring_color, focused.background) >= 3.0);
}
