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
    ScaleContext, assert_glyph_text, center, contains_ink, content, glyph_outline, glyphs_in, key,
    mount_fixture, mount_with_declarations, part_in, set_text_ink, settle, text_glyphs, visual,
};
#[cfg(feature = "registry-goldens")]
use super::{changed_points, pixels};
use crate::{
    craft_harness::only,
    fixtures::{keyed, text},
};

#[test]
fn visual_qa_password_input_symmetric_inset() {
    #[cfg(feature = "registry-goldens")]
    let mut gpu = pixels::renderer();
    for theme in ["light", "dark", "high-contrast"] {
        let mut ui = mount_with_declarations(
            "app",
            theme,
            PASSWORD_DECLARATIONS,
            r#"PasswordInput(value <=> password, show_submit: true, w: 260px) {
    on submit => emit login_submit()
}"#,
            DataStore::new(),
        );
        settle(&mut ui);
        let password_frame = keyed(&ui, "password_frame");
        let frame = ui.tree.box_model(password_frame).unwrap().padding;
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
        assert_eq!(button.height, 24.0, "{theme}");
        assert!(
            smallest > 0.0 && largest - smallest <= 1.5,
            "{theme}: top, bottom and right insets {insets:?}"
        );

        #[cfg(feature = "registry-goldens")]
        let painted = pixels::capture(&mut gpu, &ui);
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

        #[cfg(feature = "registry-goldens")]
        {
            set_text_ink(&mut ui, caption, Color::TRANSPARENT);
            settle(&mut ui);
            let blank = pixels::capture(&mut gpu, &ui);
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
    let root = ui.root();
    let edit_bounds = content(&ui, input);
    let masked_glyphs = glyphs_in(&ui, edit_bounds).collect::<Vec<_>>();
    assert_glyph_text(&ui, &masked_glyphs, &mask);

    #[cfg(feature = "registry-goldens")]
    {
        let mut gpu = pixels::renderer();
        let (mut other, other_input) = typed_password("Zebra9?%");
        let first = pixels::capture(&mut gpu, &ui);
        let second = pixels::capture(&mut gpu, &other);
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
        let bullets = pixels::capture(&mut gpu, &other);
        set_text_ink(&mut other, other_input, Color::TRANSPARENT);
        other.pump(Duration::ZERO).unwrap();
        let blank = pixels::capture(&mut gpu, &other);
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
    let editor = public.nodes.iter().find(|node| node.id == input).unwrap();
    assert!(editor.semantics.flags.contains(SemanticsFlags::SECRET));
    assert_eq!(editor.semantics.labelled_by, Some(label));
    assert_eq!(editor.semantics.described_by, Some(description));
    assert!(!format!("{public:?}").contains(SENTINEL));
    assert!(!format!("{:?}", ui.tree.snapshot(SnapshotMode::Inspector)).contains(SENTINEL));
    check_a11y_invariants(&public).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    assert_password_accesskit(&ui, input, label, description, SENTINEL);

    assert!(ui.take_output().actions.is_empty());
    key(&mut ui, KeyCode::Enter, Modifiers::default());
    let actions = ui.take_output().actions;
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

const PASSWORD_DECLARATIONS: &str = r#"
state password: Secret<String> = ""
action login_submit() = "login.submit"
"#;

fn typed_password(password: &str) -> (FretTester, NodeId) {
    let mut ui = mount_with_declarations(
        "app",
        "light",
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

#[test]
fn visual_qa_search_input_stretches_editor_without_clipping_descenders() {
    let mut store = DataStore::new();
    let query = store.path("query");
    assert!(store.set(query, "png".into()));
    let mut ui = mount_fixture(
        "app",
        r#"@fret(1)

import { AppTokens, SearchInput, light } from "@fret_ui/app/index.fret"

extern query: String = "query"

export component Fixture() {
    col(w: 320px, h: 120px, pad: 20px, bg: $AppTokens.surface.base) {
        SearchInput(query <=> query, label: "Search exports", match_count: 1)
    }
}
"#
        .into(),
        store,
    );
    settle(&mut ui);
    let input = ui.tree.find_by_key(ui.root(), "search_input").unwrap();
    let frame = ui.tree.parent(input).unwrap();
    let input_rect = visual(&ui, input);
    let frame_rect = visual(&ui, frame);
    assert!(
        input_rect.height >= frame_rect.height - 4.0,
        "search editor must stretch to frame height instead of collapsing to cap-height: input={input_rect:?}, frame={frame_rect:?}"
    );
    let mut outlines = ScaleContext::new();
    let mut found = 0usize;
    for (_, glyph) in text_glyphs(&ui) {
        let ink = glyph_outline(&ui, &mut outlines, glyph);
        if input_rect.intersection(ink).is_some() {
            found += 1;
            assert!(
                ink.y >= input_rect.y && ink.y + ink.height <= input_rect.y + input_rect.height,
                "search input descender clipped by editor bounds: ink={ink:?}, editor={input_rect:?}"
            );
        }
    }
    assert_eq!(found, 3, "expected all 3 glyphs of `png` inside editor");
}
