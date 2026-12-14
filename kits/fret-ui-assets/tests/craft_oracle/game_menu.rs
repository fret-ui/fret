use fret_core::{InputEvent, KeyCode, KeyStroke, Modifiers, PseudoState};
use fret_data::{DataStore, UiValue};
use fret_test::Finder;

use super::{assert_action, craft_harness, only, required_bounds};

#[test]
fn game_menu_reorder_preserves_focus_selection_and_exact_row_key_actions() {
    const RESUME: u64 = (1_u64 << 53) + 1;
    const SETTINGS: u64 = RESUME + 1;
    let item = |id: u64, label: &str| {
        craft_harness::record([("id", id.into()), ("caption", UiValue::from(label))])
    };
    let resume = item(RESUME, "Resume patrol");
    let settings = item(SETTINGS, "Controller settings");
    let mut store = DataStore::new();
    let items = store.path("menu.items");
    let selected = store.path("menu.selected");
    assert!(store.set(items, vec![resume.clone(), settings.clone()].into()));
    assert!(store.set(selected, RESUME.into()));
    let mut ui =
        craft_harness::SceneBuilder::new(include_str!("../fixtures/team_game.fret"), [420, 300])
            .store(store)
            .mount();
    let resume_button = Finder::Label("Resume patrol");
    let settings_button = Finder::Label("Controller settings");
    let a = only(&ui, &resume_button);
    let b = only(&ui, &settings_button);
    let occupant = ui.tree.occupant_id(a).unwrap();
    assert!(ui.tree.set_focus_in(ui.root(), a));

    for (before, rows) in [
        (true, vec![resume.clone(), settings.clone()]),
        (false, vec![settings, resume]),
    ] {
        let _ = ui.store.set(items, rows.into());
        ui.pump_until_settled().unwrap();
        assert_eq!(only(&ui, &resume_button), a);
        assert_eq!(only(&ui, &settings_button), b);
        assert_eq!(ui.tree.occupant_id(a), Some(occupant));
        assert_eq!(ui.tree.focused(), Some(a));
        assert_eq!(
            required_bounds(&ui, a).y < required_bounds(&ui, b).y,
            before
        );
        assert!(ui.tree.pseudo_state(a).contains(PseudoState::SELECTED));
        assert!(!ui.tree.pseudo_state(b).contains(PseudoState::SELECTED));
        let stroke = KeyStroke::logical(KeyCode::Enter, Modifiers::default());
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyUp { stroke });
        ui.pump_until_settled().unwrap();
        assert_action(&mut ui, "menu.pick", Some(RESUME.into()));
    }
    ui.click(&settings_button, true).unwrap();
    ui.pump_until_settled().unwrap();
    assert_action(&mut ui, "menu.pick", Some(SETTINGS.into()));
}
