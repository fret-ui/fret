use std::time::Duration;

use fret_core::{
    ChangeSource, InputEvent, KeyCode, Modifiers, NodeId, UiAction,
    observe::SnapshotMode,
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::{DataStore, PathPrivacy, UiValue};
use fret_render::Color;
use fret_test::{Finder, FretTester, check_a11y_invariants};

use super::{
    SCALE, ScaleContext, assert_glyph_text, center, contains_ink, content, glyph_outline,
    glyphs_in, key, mount_with_declarations, part_in, set_text_ink, settle, text_glyphs, visual,
};
gpu_only! { use super::{changed_points, pixels}; }
use crate::{
    craft_harness::only,
    fixtures::{keyed, text},
};

#[test]
fn visual_qa_password_input_symmetric_inset() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut ui = mount_with_declarations(
            "app",
            theme,
            &["PasswordInput"],
            PASSWORD_DECLARATIONS,
            r#"PasswordInput(value <=> password, show_submit: true, w: 260px) {
    on submit => emit login_submit()
}"#,
            DataStore::new(),
        );
        settle(&mut ui);
        let password_frame = keyed(&ui, "password_frame");
        let frame = ui.tree.box_model(password_frame).unwrap().padding();
        let submit = only(
            &ui,
            Finder::Label("Submit")
                .and(Finder::Role(SemanticsRole::Button))
                .within(Finder::Id(password_frame)),
        );
        let caption = part_in(&ui, submit, "caption");
        let button = visual(&ui, submit);
        let insets = [
            button.y - frame.y,
            frame.y + frame.height - button.y - button.height,
            frame.x + frame.width - button.x - button.width,
        ];
        let smallest = insets.into_iter().fold(f32::INFINITY, f32::min);
        let largest = insets.into_iter().fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(button.height, 24.0 * SCALE, "{theme}");
        assert!(
            smallest > 0.0 && largest - smallest <= 1.5,
            "{theme}: top, bottom and right insets {insets:?}"
        );

        gpu_only! { let painted = pixels::capture(&ui); }
        let marker = Color::from_srgb8(23, 161, 219, 255);
        set_text_ink(&mut ui, caption, marker);
        settle(&mut ui);
        let glyphs = text_glyphs(&ui)
            .filter_map(|(ink, glyph)| (ink == marker).then_some(glyph))
            .collect::<Vec<_>>();
        assert_glyph_text(&ui, &glyphs, "Submit");
        let mut outlines = ScaleContext::new();
        let mut top = f32::INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        for glyph in glyphs {
            let ink = glyph_outline(&ui, &mut outlines, glyph);
            assert!(contains_ink(button, ink), "{theme}: submit glyph {ink:?}");
            top = top.min(ink.y);
            bottom = bottom.max(ink.y + ink.height);
        }
        let midpoint = center(button)[1];
        assert!(
            ((top + bottom) * 0.5 - midpoint).abs() <= 1.5,
            "{theme}: submit glyphs at {top}..{bottom}, center at {midpoint}"
        );

        gpu_only! {
            set_text_ink(&mut ui, caption, Color::TRANSPARENT);
            settle(&mut ui);
            let blank = pixels::capture(&ui);
            let (top, bottom) = changed_points(&painted.image, &blank.image).fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(top, bottom), ([x, y], _, _)| {
                    assert!(button.contains(x, y), "{theme}: submit pixels at {x}, {y}");
                    (top.min(y), bottom.max(y))
                },
            );
            assert!(
                top < bottom && ((top + bottom) * 0.5 - midpoint).abs() <= 1.5,
                "{theme}: submit pixels at {top}..{bottom}, center at {midpoint}"
            );
        }
    }
}

#[test]
fn visual_qa_password_input_zero_plaintext_audit() {
    const SENTINEL: &str = "Hunter2!";
    let mask = "●".repeat(SENTINEL.chars().count());
    let (mut ui, input) = typed_password(SENTINEL);
    assert!(ui.find_all(&Finder::Key("password_reveal")).is_empty());
    let root = ui.root();
    let edit_bounds = content(&ui, input);
    let masked_glyphs = glyphs_in(&ui, edit_bounds).collect::<Vec<_>>();
    assert_glyph_text(&ui, &masked_glyphs, &mask);

    gpu_only! {
        let (mut other, other_input) = typed_password("Zebra9?%");
        let first = pixels::capture(&ui);
        let second = pixels::capture(&other);
        assert!(
            first.image == second.image,
            "the full frame depends on the secret"
        );

        // Advance the virtual clock to hide the caret before measuring each bullet's ink.
        let blink = other
            .tree
            .caret_redraw_after(other.root())
            .expect("active caret");
        other.pump(Duration::from_secs_f32(blink + 0.01)).unwrap();
        let glyphs = glyphs_in(&other, content(&other, other_input)).collect::<Vec<_>>();
        assert_glyph_text(&other, &glyphs, &mask);
        let bullets = pixels::capture(&other);
        set_text_ink(&mut other, other_input, Color::TRANSPARENT);
        other.pump(Duration::ZERO).unwrap();
        let blank = pixels::capture(&other);
        let mut outlines = ScaleContext::new();
        for glyph in glyphs {
            let ink = glyph_outline(&other, &mut outlines, glyph);
            assert!(
                pixels::region_changed(&bullets, &blank, ink),
                "missing bullet ink at {ink:?}"
            );
        }
    }

    assert!(ui.tree.set_text_selection_utf16(input, [0, SENTINEL.len()]));
    assert_eq!(ui.tree.copy_selection(root), None);
    assert_eq!(ui.tree.cut_selection(root, ChangeSource::Keyboard), None);
    assert_eq!(ui.tree.text_edit(input).unwrap().draft(), SENTINEL);
    let label = keyed(&ui, "field_label");
    let description = keyed(&ui, "field_hint");
    let public = ui.snapshot();
    let editor = public
        .nodes()
        .iter()
        .find(|node| node.id() == input)
        .unwrap();
    assert!(editor.semantics().flags.contains(SemanticsFlags::SECRET));
    assert_eq!(editor.semantics().labelled_by, Some(label));
    assert_eq!(editor.semantics().described_by, Some(description));
    assert!(!format!("{public:?}").contains(SENTINEL));
    assert!(!format!("{:?}", ui.tree.snapshot(SnapshotMode::Inspector)).contains(SENTINEL));
    check_a11y_invariants(&public).unwrap();
    cpu_only! {
        #[cfg(not(target_arch = "wasm32"))]
        assert_password_accesskit(&ui, input, label, description, SENTINEL);
    }

    assert!(ui.take_output().actions().is_empty());
    key(&mut ui, KeyCode::Enter, Modifiers::default());
    let actions = ui.take_output().into_actions();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { source, action, payload: None, .. }]
        if *source == input && ui.store.action_interner().resolve(*action) == Some("login.submit"))
    );
    assert!(!format!("{actions:?}").contains(SENTINEL));
    let host_secret = ui.store.path("host.password");
    assert!(ui.store.set_privacy(host_secret, PathPrivacy::Secret));
    let draft = ui
        .tree
        .text_edit(input)
        .expect("host can read submitted draft")
        .draft();
    assert_eq!(draft, SENTINEL);
    assert!(ui.store.set(host_secret, text(draft)));
    assert_eq!(
        ui.store.get(host_secret).and_then(UiValue::as_str),
        Some(SENTINEL)
    );
    assert!(ui.store.public_value(host_secret).is_none());
    assert!(ui.store.inspect_paths(usize::MAX).all(|(_, name, value)| {
        !name.contains(SENTINEL) && !format!("{value:?}").contains(SENTINEL)
    }));
}

#[test]
fn password_reveal_is_visual_only_and_resets_on_submit_and_disable() {
    let mut store = DataStore::new();
    let disabled = store.path("disabled");
    let allow_reveal = store.path("allow_reveal");
    assert!(store.set(disabled, false.into()));
    assert!(store.set(allow_reveal, true.into()));
    let mut ui = mount_with_declarations(
        "app",
        "light",
        &["PasswordInput"],
        r#"state password: String = ""
extern readonly disabled: Bool = "disabled"
extern readonly allow_reveal: Bool = "allow_reveal""#,
        r#"PasswordInput(value <=> password, label: "Account password", description: "Required to unlock", allow_reveal: allow_reveal, disabled: disabled, show_submit: true)"#,
        store,
    );
    settle(&mut ui);
    let input = only(&ui, Finder::Role(SemanticsRole::TextInput));
    let password = "Hunter2!";
    assert!(ui.tree.set_focus_in(ui.root(), input));
    assert!(
        ui.dispatch(InputEvent::TextCommit(password.into()))
            .consumed
    );
    let check = |ui: &mut FretTester,
                 step: &str,
                 revealed: bool,
                 expected: &str,
                 expect_toggle: bool| {
        settle(ui);
        if expect_toggle {
            let toggle = keyed(ui, "password_reveal");
            let label = if revealed {
                "Hide password"
            } else {
                "Show password"
            };
            assert_eq!(only(ui, Finder::Label(label)), toggle, "{step}");
            assert_eq!(
                ui.tree.authored_semantics(toggle).unwrap().pressed,
                Some(revealed),
                "{step}"
            );
        } else {
            assert!(
                ui.tree.find_by_key(ui.root(), "password_reveal").is_none(),
                "{step}"
            );
        }
        let edit = ui.tree.text_edit(input).unwrap();
        assert_eq!(edit.config().unwrap().reveal_masked, revealed, "{step}");
        assert_eq!(edit.draft(), expected, "{step}");
        let glyphs = glyphs_in(ui, content(ui, input)).collect::<Vec<_>>();
        let expected_mask = "●".repeat(expected.len());
        assert_glyph_text(
            ui,
            &glyphs,
            if revealed { expected } else { &expected_mask },
        );
        assert!(
            ui.tree
                .semantic_flags(input)
                .contains(SemanticsFlags::SECRET)
        );
        assert!(!format!("{:?}", ui.snapshot()).contains(expected));
        assert!(!format!("{:?}", ui.tree.snapshot(SnapshotMode::Inspector)).contains(expected));
        assert!(ui.store.inspect_paths(usize::MAX).all(|(_, name, value)| {
            !name.contains(expected) && !format!("{value:?}").contains(expected)
        }));
        cpu_only! {
            #[cfg(not(target_arch = "wasm32"))]
            assert_password_accesskit(ui, input, keyed(ui, "field_label"), keyed(ui, "field_hint"), expected);
        }
    };
    check(&mut ui, "initial", false, password, true);
    // Pointer click reveals; focusing input to edit keeps reveal active; clicking toggle hides cleanly.
    let toggle_id = keyed(&ui, "password_reveal");
    ui.click(&Finder::Id(toggle_id), true).unwrap();
    check(&mut ui, "click_reveal", true, password, true);
    assert!(ui.tree.set_focus_in(ui.root(), input));
    assert!(ui.dispatch(InputEvent::TextCommit("9".into())).consumed);
    let edited = "Hunter2!9";
    check(&mut ui, "edit_revealed", true, edited, true);
    ui.click(&Finder::Id(toggle_id), true).unwrap();
    check(&mut ui, "click_hide", false, edited, true);
    // Keyboard Space activates the headless::Toggle reveal control as well.
    assert!(ui.tree.set_focus_in(ui.root(), toggle_id));
    let space = fret_core::KeyStroke::logical(fret_core::KeyCode::Space, Default::default());
    assert!(
        ui.dispatch(InputEvent::KeyDown {
            stroke: space.clone(),
            repeat: false,
        })
        .consumed
    );
    assert!(ui.dispatch(InputEvent::KeyUp { stroke: space }).consumed);
    check(&mut ui, "space_reveal", true, edited, true);
    // Submitting re-masks the password.
    let submit = Finder::Label("Submit").and(Finder::Role(SemanticsRole::Button));
    ui.click(&submit, true).unwrap();
    check(&mut ui, "submit_remasks", false, edited, true);
    // Disabling resets revealed state so re-enabling does not auto-reveal.
    ui.click(&Finder::Id(toggle_id), true).unwrap();
    check(&mut ui, "re_reveal_before_disable", true, edited, true);
    assert!(ui.store.set(disabled, true.into()));
    check(&mut ui, "disabled_resets", false, edited, true);
    assert!(ui.store.set(disabled, false.into()));
    check(&mut ui, "reenabled_stays_masked", false, edited, true);
    // Revoking allow_reveal resets revealed state so restoring permission does not auto-reveal.
    ui.click(&Finder::Id(toggle_id), true).unwrap();
    check(&mut ui, "re_reveal_before_disallow", true, edited, true);
    assert!(ui.store.set(allow_reveal, false.into()));
    check(&mut ui, "disallow_resets", false, edited, false);
    assert!(ui.store.set(allow_reveal, true.into()));
    check(&mut ui, "reallow_stays_masked", false, edited, true);
}

const PASSWORD_DECLARATIONS: &str = r#"
state password: String = ""
action login_submit() = "login.submit"
"#;

fn typed_password(password: &str) -> (FretTester, NodeId) {
    let mut ui = mount_with_declarations(
        "app",
        "light",
        &["PasswordInput"],
        PASSWORD_DECLARATIONS,
        r#"PasswordInput(value <=> password, label: "Account password", description: "Required to unlock", show_submit: true) {
    on submit => emit login_submit()
}"#,
        DataStore::new(),
    );
    settle(&mut ui);
    let input = only(&ui, Finder::Role(SemanticsRole::TextInput));
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, input));
    assert!(
        ui.dispatch(InputEvent::TextCommit(password.into()))
            .consumed
    );
    ui.pump(Duration::ZERO).unwrap();
    (ui, input)
}

cpu_only! {
#[cfg(not(target_arch = "wasm32"))]
fn assert_password_accesskit(
    ui: &FretTester,
    input: NodeId,
    label: NodeId,
    description: NodeId,
    sentinel: &str,
) {
    use crate::accessibility::{access_id, bridge, project, published};
    use fret_a11y::accesskit::{Action, Role};

    let mut a11y = bridge();
    let update = project(&mut a11y, ui);
    let editor = published(&update, &a11y, input);
    assert_eq!(editor.role(), Role::PasswordInput);
    assert_eq!(editor.labelled_by(), [access_id(&a11y, label)]);
    assert_eq!(editor.described_by(), [access_id(&a11y, description)]);
    assert_eq!(
        published(&update, &a11y, label).value(),
        Some("Account password")
    );
    assert_eq!(
        published(&update, &a11y, description).value(),
        Some("Required to unlock")
    );
    assert!(
        editor.value().is_none()
            && editor.children().is_empty()
            && editor.text_selection().is_none()
    );
    assert!(!editor.supports_action(Action::SetValue));
    assert!(!format!("{update:?}").contains(sentinel));
}

    use super::mount_fixture;
    include!("text_inputs_cpu.rs");
}
