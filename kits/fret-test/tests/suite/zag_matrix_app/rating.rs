use super::{
    Projection, center, commit, control, focus, frame, mount, mount_at, move_pointer, node, parts,
    press, reject,
};
use fret_a11y::accesskit::{Action, Role};
use fret_core::{
    KeyCode, NavDirection, PointerButton, PointerId, PseudoState, input::PointerPhase,
};

const RATING: &str = r#"@fret(1)
import { Rating } from "@fret_ui/app"
extern score: Number
extern rtl: Bool
export component Main() {
    col(pad: 12dp, direction: rtl ? .rtl : .ltr) {
        Rating(value <=> score, allow_half: true, allow_clear: true, a11y_label: "Avis", item_label: "{value} sur {count}")
    }
}"#;

#[test]
fn pointer_and_keyboard_veto_restore_the_slider_and_items() {
    for rtl in [false, true] {
        let mut ui = mount(RATING, &[("score", 2.0.into()), ("rtl", rtl.into())]);
        let rating = control(&ui, "rating");
        let root = rating.node();
        let stars: Vec<_> = parts(rating, "item").collect();
        assert_eq!(stars.len(), 5);
        let projection = Projection::new(&ui);
        let native = projection.node(root);
        assert_eq!(native.role(), Role::Slider);
        assert_eq!(native.label(), Some("Avis"));
        assert_eq!(native.numeric_value(), Some(2.));
        assert_eq!(native.value(), Some("2 sur 5"));
        for action in [Action::Increment, Action::Decrement, Action::SetValue] {
            assert!(native.supports_action(action));
        }
        let [x, y] = center(&ui, stars[3]);
        let point = [x + if rtl { 6. } else { -6. }, y];
        move_pointer(&mut ui, PointerId::Mouse, [0., 0.], point);
        assert!(
            ui.tree
                .pseudo_state(stars[3])
                .contains(PseudoState::INDETERMINATE)
        );
        assert_eq!(Projection::new(&ui).node(root).numeric_value(), Some(2.));
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Mouse, point));
        }
        frame(&mut ui);
        let action = commit(&mut ui, "score", 3.5.into());
        reject(&mut ui, &action);
        assert!(
            !ui.tree
                .pseudo_state(stars[3])
                .intersects(PseudoState::INDETERMINATE | PseudoState::SELECTED)
        );
        assert!(
            ui.tree
                .pseudo_state(stars[1])
                .contains(PseudoState::CHECKED)
        );
        focus(&mut ui, root);
        press(&mut ui, KeyCode::Arrow(NavDirection::Up));
        let action = commit(&mut ui, "score", 2.5.into());
        reject(&mut ui, &action);
        assert_eq!(ui.tree.focused(), Some(root));
        assert_eq!(Projection::new(&ui).node(root).numeric_value(), Some(2.));
    }
}

#[test]
fn changing_count_and_step_reprojects_the_bound_score_without_a_write() {
    let mut ui = mount(
        r#"@fret(1)
import { Rating } from "@fret_ui/app"
extern score: Number
extern count: Number
extern half: Bool
export component Main() {
    Rating(value <=> score, count: count, allow_half: half)
}"#,
        &[
            ("score", 3.6.into()),
            ("count", 5.0.into()),
            ("half", false.into()),
        ],
    );
    let count = ui.store.path("count");
    let half = ui.store.path("half");
    let score = ui.store.path("score");
    for (n, halves, items, expected) in [
        (5., false, 5, 4.),
        (0., true, 1, 1.),
        (24., true, 20, 3.5),
        (4.7, true, 4, 3.5),
    ] {
        let _ = ui.store.set(count, n.into());
        let _ = ui.store.set(half, halves.into());
        frame(&mut ui);
        let rating = control(&ui, "rating");
        assert_eq!(parts(rating, "item").count(), items);
        let native = Projection::new(&ui);
        let slider = native.node(rating.node());
        assert_eq!(slider.label(), Some("Rating"));
        assert_eq!(slider.numeric_value(), Some(expected));
        assert_eq!(slider.max_numeric_value(), Some(items as f64));
        assert_eq!(ui.store.get(score), Some(&3.6.into()));
        assert!(ui.take_output().actions().is_empty());
    }
}

const SHEET: &str = r#"@fret(1)
import { Rating } from "@fret_ui/app/core"
import { AppTokens, dark, high_contrast } from "@fret_ui/app/themes"
extern title: String
extern theme_id: Int
export component Main() {
    state empty: Number = 0.0
    state whole: Number = 3.0
    state half: Number = 3.5
    state preview: Number = 1.0
    state focused: Number = 4.0
    col(w: 100%, h: 100%, bg: $AppTokens.surface.base, color: $AppTokens.text.primary,
        font_family: $AppTokens.font.ui, font_size: 14dp, pad: 24dp, gap: 14dp)
        @theme(apply: theme_id == 2 ? high_contrast : theme_id == 1 ? dark : AppTokens) {
        text(title, font_size: 20dp, font_weight: 650)
        row(w: 100%, h: 40dp, align_y: .center) {
            text("Empty", w: 120dp)
            Rating(value <=> empty)
        }
        row(w: 100%, h: 40dp, align_y: .center) {
            text("3 / 5", w: 120dp)
            Rating(value <=> whole)
        }
        row(w: 100%, h: 40dp, align_y: .center) {
            text("3.5 / 5", w: 120dp)
            Rating(value <=> half, allow_half: true)
        }
        row(w: 100%, h: 40dp, align_y: .center) {
            text("Preview", w: 120dp)
            Rating(key: "preview", value <=> preview, allow_half: true)
        }
        row(w: 100%, h: 40dp, align_y: .center) {
            text("Focused", w: 120dp)
            Rating(key: "focused", value <=> focused)
        }
        row(w: 100%, h: 40dp, align_y: .center) {
            text("Read-only", w: 120dp)
            Rating(value <=> whole, read_only: true)
        }
        row(w: 100%, h: 40dp, align_y: .center) {
            text("Disabled", w: 120dp)
            Rating(value <=> whole, disabled: true)
        }
        row(w: 100%, h: 40dp, align_y: .center) {
            text("RTL 3.5 / 5", w: 120dp)
            Rating(value <=> half, allow_half: true, direction: .rtl)
        }
    }
}"#;

#[test]
fn rating_states() {
    #[cfg(feature = "golden")]
    let mut sheet = crate::matrix_capture::Sheet::default();
    for (theme, title) in ["Light", "Dark", "High contrast"].into_iter().enumerate() {
        let mut ui = mount_at(
            SHEET,
            &[("theme_id", (theme as i64).into()), ("title", title.into())],
            (336., 524.),
            |env| env.high_contrast = theme == 2,
        );
        ui.text_cache().register_font_bytes(include_bytes!(
            "../../../../../registries/fret-ui-app/fonts/InterVariable.ttf"
        ));
        frame(&mut ui);
        let preview = node(&ui, "preview");
        let focused = node(&ui, "focused");
        focus(&mut ui, preview);
        press(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(focused));
        let [x, y] = center(&ui, preview);
        move_pointer(&mut ui, PointerId::Mouse, [0., 0.], [x + 40., y]);
        assert_eq!(ui.tree.state_attr(preview, "data-active"), Some("true"));
        assert_eq!(
            ui.tree
                .semantic_node(preview)
                .unwrap()
                .numeric
                .unwrap()
                .value(),
            1.
        );
        #[cfg(feature = "golden")]
        sheet.push(&mut ui);
    }
    #[cfg(feature = "golden")]
    sheet.save("rating-states.png", 3);
}
