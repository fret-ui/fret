use std::ops::Range;

use fret_core::input::CaptureRequest;
use fret_core::text::{Affinity, Caret, TextEditConfig, TextLayoutCache};
use fret_core::{
    ActionId, ChangeSource, CommitPolicy, EditMode, EditPhase, InputEvent, KeyBinding, KeyChord,
    KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, NodeKind, NodeStyle, PathId, PhysicalKey,
    PointerButton, PointerId, ShortcutPlatform, UiAction, UiTree, UiValue, Utf16Range,
    WriteBinding,
    behaviors::{Layer, LayerKind},
};
use fret_render::Rect;
use unicode_segmentation::UnicodeSegmentation;

fn field(tree: &mut UiTree, value: &str, multiline: bool) -> NodeId {
    let id = tree.spawn(
        NodeKind::Text(value.into()),
        NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
    );
    tree.set_text_input(
        id,
        Some(TextEditConfig::default().with(|config| config.multiline = multiline)),
    );
    id
}

fn key(tree: &mut UiTree, root: NodeId, stroke: KeyStroke) {
    assert!(
        tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            },
            Default::default()
        )
        .consumed
    );
}

fn press(tree: &mut UiTree, root: NodeId, code: KeyCode) {
    key(tree, root, KeyStroke::logical(code, Modifiers::default()));
}

fn undo(tree: &mut UiTree, root: NodeId) {
    let modifiers = tree.shortcut_platform().primary_modifiers();
    key(
        tree,
        root,
        KeyStroke::logical(KeyCode::Character("z".into()), modifiers),
    );
}

fn redo(tree: &mut UiTree, root: NodeId) {
    let modifiers = tree.shortcut_platform().primary_modifiers();
    key(
        tree,
        root,
        KeyStroke::physical(
            PhysicalKey::from_ascii(b'z').unwrap(),
            Modifiers {
                shift: true,
                ..modifiers
            },
        ),
    );
}

fn commit(tree: &mut UiTree, root: NodeId, text: &str) {
    assert!(
        tree.dispatch(
            root,
            InputEvent::TextCommit(text.into()),
            Default::default()
        )
        .consumed
    );
}

fn preedit(tree: &mut UiTree, root: NodeId, text: &str) {
    assert!(
        tree.dispatch(
            root,
            InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16: Some(Utf16Range::new(0, 0)),
            },
            Default::default()
        )
        .consumed
    );
}

fn draft(tree: &UiTree, id: NodeId) -> &str {
    tree.text_edit(id).unwrap().draft()
}

#[test]
fn typing_backspace_and_forward_delete_each_coalesce() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "", false);
    assert!(tree.set_focus_in(id, id));

    for text in ["a", "é", "👩‍🚀", "b"] {
        commit(&mut tree, id, text);
    }
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "");
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aé👩‍🚀b");

    for _ in 0..2 {
        press(&mut tree, id, KeyCode::Backspace);
    }
    assert_eq!(draft(&tree, id), "aé");
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aé👩‍🚀b");
    assert_eq!(tree.text_edit(id).unwrap().caret_utf16(), 8);
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aé");
    assert!(tree.set_text_selection_utf16(id, [0; 2]));
    for _ in 0..2 {
        press(&mut tree, id, KeyCode::Delete);
    }
    assert_eq!(draft(&tree, id), "");
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aé");
    assert_eq!(tree.text_edit(id).unwrap().caret_utf16(), 0);
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), "");
}

#[test]
fn injected_pauses_whitespace_and_newlines_split_undo_groups() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "", true);
    assert!(tree.set_focus_in(id, id));
    for (time, text) in [
        (0, "o"),
        (10_000_000, "n"),
        (20_000_000, "e"),
        (40_000_000, "\u{a0}"),
        (60_000_000, "t"),
        (70_000_000, "w"),
        (80_000_000, "o"),
        (100_000_000, "\n"),
        (120_000_000, "x"),
        (870_000_000, "y"),
        (900_000_000, "z"),
    ] {
        tree.sample_frame_time(time);
        commit(&mut tree, id, text);
    }
    assert_eq!(draft(&tree, id), "one\u{a0}two\nxyz");
    for expected in [
        "one\u{a0}two\nx",
        "one\u{a0}two\n",
        "one\u{a0}two",
        "one\u{a0}",
        "one",
        "",
    ] {
        undo(&mut tree, id);
        assert_eq!(draft(&tree, id), expected);
    }
    for expected in [
        "one",
        "one\u{a0}",
        "one\u{a0}two",
        "one\u{a0}two\n",
        "one\u{a0}two\nx",
        "one\u{a0}two\nxyz",
    ] {
        redo(&mut tree, id);
        assert_eq!(draft(&tree, id), expected);
    }
}

#[test]
fn control_y_redoes_only_on_the_control_platform() {
    for platform in [ShortcutPlatform::MacOs, ShortcutPlatform::Control] {
        let mut tree = UiTree::new();
        tree.set_shortcut_platform(platform);
        let id = field(&mut tree, "", false);
        assert!(tree.set_focus_in(id, id));
        let ctrl_y = KeyStroke::logical(
            KeyCode::Character("Y".into()),
            ShortcutPlatform::Control.primary_modifiers(),
        );
        tree.keymap_mut().bind(KeyBinding {
            when: None,
            args: None,
            chord: KeyChord::single(ctrl_y.clone()),
            context: None,
            action: ActionId(1),
            layer: 0,
            allow_in_text_input: true,
            repeat: false,
            route: Default::default(),
        });
        commit(&mut tree, id, "a");
        undo(&mut tree, id);
        assert_eq!(draft(&tree, id), "");

        key(&mut tree, id, ctrl_y);
        match platform {
            ShortcutPlatform::MacOs => {
                assert_eq!(draft(&tree, id), "");
                assert!(matches!(
                    tree.pending_actions(),
                    [UiAction::Trigger {
                        action: ActionId(1),
                        ..
                    }]
                ));
                redo(&mut tree, id);
            }
            ShortcutPlatform::Control => assert!(tree.pending_actions().is_empty()),
        }
        assert_eq!(draft(&tree, id), "a");
    }
}

#[test]
fn escape_cancels_ime_then_requests_modal_dismissal_without_ending_a_change_editor() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let previous = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    assert!(tree.set_focus_in(root, previous));
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    let input = field(&mut tree, "base", false);
    tree.append_child(modal, input).unwrap();
    bind(&mut tree, input, CommitPolicy::Change);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(modal, LayerKind::Modal).with(|layer| {
            layer.dismiss_on_escape = true;
            layer.initial_focus = Some(input);
        }),
    ))
    .unwrap();
    let popover = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popover, LayerKind::Popover),
    ))
    .unwrap();

    let shortcut = KeyStroke::logical(KeyCode::Function(2), Modifiers::default());
    tree.keymap_mut().bind(KeyBinding {
        when: None,
        args: None,
        chord: KeyChord::single(shortcut.clone()),
        context: None,
        action: ActionId(1),
        layer: 0,
        allow_in_text_input: true,
        repeat: false,
        route: Default::default(),
    });
    key(&mut tree, root, shortcut);
    assert!(tree.pending_actions().is_empty());

    preedit(&mut tree, root, "ni");
    assert!(
        tree.capture_pointer(CaptureRequest::pointer(fret_core::input::PointerCapture {
            id: PointerId::Mouse,
            target: input,
            button: PointerButton::Primary,
            pointer_lock: false,
            cancel_on_escape: true,
        }))
    );
    press(&mut tree, root, KeyCode::Escape);
    assert!(tree.pointer_capture(PointerId::Mouse).is_some());
    assert!(tree.release_pointer_capture(PointerId::Mouse, input));
    assert!(tree.marked_range_utf16(input).is_none());
    assert!(tree.drain_dismiss_attempts().next().is_none());
    assert_eq!(draft(&tree, input), "base");

    press(&mut tree, root, KeyCode::Escape);
    let rejected = tree.drain_dismiss_attempts().next().unwrap();
    assert_eq!(rejected.root, modal);
    assert!(tree.resolve_dismiss_attempt(rejected, false));
    assert_eq!(tree.focused(), Some(input));
    assert!(tree.is_text_editing(input));
    assert!(tree.pending_actions().is_empty());
    press(&mut tree, root, KeyCode::Character("!".into()));
    commit(&mut tree, root, "!");
    assert_eq!(draft(&tree, input), "base!");
    assert_eq!(tree.drain_actions().count(), 1);

    press(&mut tree, root, KeyCode::Escape);
    let accepted = tree.drain_dismiss_attempts().next().unwrap();
    assert!(tree.resolve_dismiss_attempt(accepted, true));
    assert!(!tree.layers().contains(modal));
    assert_eq!(tree.focused(), Some(previous));
}

#[test]
fn mac_option_arrows_move_and_extend_by_paragraph_before_shortcuts() {
    let mut tree = UiTree::new();
    tree.set_shortcut_platform(ShortcutPlatform::MacOs);
    let input = field(&mut tree, "first\r\nsecond\nthird", true);
    assert!(tree.set_focus_in(input, input));
    assert!(tree.set_text_selection_utf16(input, [9, 9]));
    let stroke = |direction, shift| {
        KeyStroke::logical(
            KeyCode::Arrow(direction),
            Modifiers {
                alt: true,
                shift,
                ..Modifiers::default()
            },
        )
    };
    for (direction, shift) in [
        (NavDirection::Up, false),
        (NavDirection::Down, false),
        (NavDirection::Down, true),
    ] {
        tree.keymap_mut().bind(KeyBinding {
            when: None,
            args: None,
            chord: KeyChord::single(stroke(direction, shift)),
            context: None,
            action: ActionId(90),
            layer: 0,
            allow_in_text_input: true,
            repeat: false,
            route: Default::default(),
        });
    }
    key(&mut tree, input, stroke(NavDirection::Up, false));
    assert_eq!(tree.text_edit(input).unwrap().caret_utf16(), 7);
    key(&mut tree, input, stroke(NavDirection::Up, false));
    assert_eq!(tree.text_edit(input).unwrap().caret_utf16(), 0);
    key(&mut tree, input, stroke(NavDirection::Down, false));
    assert_eq!(tree.text_edit(input).unwrap().caret_utf16(), 5);
    key(&mut tree, input, stroke(NavDirection::Down, true));
    assert_eq!(tree.text_edit(input).unwrap().caret_utf16(), 13);
    assert_eq!(tree.copy_selection(input), Some("\r\nsecond"));
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn a_move_paste_and_ime_leave_separate_typing_runs() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "", false);
    assert!(tree.set_focus_in(id, id));
    commit(&mut tree, id, "a");
    commit(&mut tree, id, "b");
    press(&mut tree, id, KeyCode::Arrow(NavDirection::Left));
    press(&mut tree, id, KeyCode::Arrow(NavDirection::Right));
    commit(&mut tree, id, "c");
    assert!(tree.paste_text(id, "贴", ChangeSource::Keyboard));
    commit(&mut tree, id, "d");
    preedit(&mut tree, id, "ni");
    preedit(&mut tree, id, "你");
    preedit(&mut tree, id, "");
    commit(&mut tree, id, "你");
    commit(&mut tree, id, "e");

    for expected in ["abc贴d你", "abc贴d", "abc贴", "abc", "ab", ""] {
        undo(&mut tree, id);
        assert_eq!(draft(&tree, id), expected);
    }
    redo(&mut tree, id);
    commit(&mut tree, id, "x");
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), "abx");
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "ab");
}

#[test]
fn history_evicts_old_edits_at_the_entry_and_byte_limits() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "", false);
    assert!(tree.set_focus_in(id, id));
    for _ in 0..130 {
        assert!(tree.paste_text(id, "a", ChangeSource::Keyboard));
    }
    for _ in 0..130 {
        undo(&mut tree, id);
    }
    assert_eq!(draft(&tree, id), "aa");

    assert!(tree.paste_text(id, "b", ChangeSource::Keyboard));
    assert!(tree.paste_text(id, "x", ChangeSource::Keyboard));
    let large = "c".repeat(1024 * 1024 - 1);
    assert!(tree.paste_text(id, &large, ChangeSource::Keyboard));
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aabx");
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aab");
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aab");
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), "aabx");
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), format!("aabx{large}"));
}

#[test]
fn a_paste_can_exceed_the_old_budget_or_the_entire_new_budget() {
    for (len, keeps_previous) in [(64 * 1024 + 1, true), (1024 * 1024 + 1, false)] {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "A😀B", false);
        assert!(tree.set_focus_in(id, id));
        assert!(tree.paste_text(id, "!", ChangeSource::Keyboard));
        assert!(tree.set_text_selection_utf16(id, [3, 1]));
        let text = "x".repeat(len);
        let expected = format!("A{text}B!");
        assert!(tree.paste_text(id, &text, ChangeSource::Keyboard));
        assert_eq!(draft(&tree, id), expected);
        undo(&mut tree, id);
        assert_eq!(draft(&tree, id), "A😀B!");
        assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 3)));
        assert_eq!(tree.text_edit(id).unwrap().caret_utf16(), 1);
        redo(&mut tree, id);
        assert_eq!(draft(&tree, id), expected);
        undo(&mut tree, id);
        undo(&mut tree, id);
        assert_eq!(
            draft(&tree, id),
            if keeps_previous { "A😀B" } else { "A😀B!" }
        );
    }
}

#[test]
fn nested_undo_groups_replay_noncontiguous_programmatic_edits_as_one_step() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "A😀BC", false);
    assert!(!tree.begin_undo_group(id));
    assert!(tree.set_focus_in(id, id));
    assert!(tree.paste_text(id, "!", ChangeSource::Keyboard));
    assert!(tree.set_text_selection_utf16(id, [3, 1]));
    assert!(tree.begin_undo_group(id));
    let replace = |tree: &mut UiTree, start, end, text| {
        assert!(tree.replace_text_in_range_utf16(
            id,
            id,
            Utf16Range::new(start, end),
            text,
            ChangeSource::Programmatic
        ));
    };
    replace(&mut tree, 1, 3, "漢");
    assert!(tree.begin_undo_group(id));
    replace(&mut tree, 3, 4, "é");
    assert!(tree.end_undo_group(id));
    replace(&mut tree, 0, 1, "xy");
    assert!(tree.end_undo_group(id));
    assert!(!tree.end_undo_group(id));
    assert_eq!(draft(&tree, id), "xy漢Bé!");

    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "A😀BC!");
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 3)));
    assert_eq!(tree.text_edit(id).unwrap().caret_utf16(), 1);
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "A😀BC");
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), "A😀BC!");
    redo(&mut tree, id);
    assert_eq!(draft(&tree, id), "xy漢Bé!");
    assert_eq!(tree.text_edit(id).unwrap().caret_utf16(), 2);
}

#[test]
fn enabling_secret_mid_session_scrubs_undo_and_redo_on_window_blur() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};

    let mut tree = UiTree::new();
    let id = field(&mut tree, "base", false);
    assert!(tree.set_focus_in(id, id));
    commit(&mut tree, id, "é");
    assert!(tree.paste_text(id, "🔒", ChangeSource::Keyboard));
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|semantics| semantics.flags = SemanticsFlags::SECRET),
        ))
        .unwrap();
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "");
    tree.set_text_authoritative_str(id, "baseé").unwrap();
    assert!(tree.paste_text(id, "🔒", ChangeSource::Keyboard));
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "baseé");
    assert!(tree.begin_undo_group(id));
    let _ = tree.dispatch(id, InputEvent::WindowFocus(false), Default::default());
    let _ = tree.dispatch(id, InputEvent::WindowFocus(true), Default::default());
    assert!(!tree.end_undo_group(id));
    redo(&mut tree, id);
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "baseé");
}

#[test]
fn undo_and_ime_cancel_restore_visual_affinity_at_a_soft_wrap() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "aa aa aa", true);
    tree.node_mut(id)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 53.0, 100.0)))
        .unwrap();
    assert!(tree.set_focus_in(id, id));
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(font_test_data::AHEM), 1);
    text.refresh_editor(&mut tree, id, id).unwrap();
    assert!(tree.set_text_selection_utf16(id, [1; 2]));
    press(&mut tree, id, KeyCode::End);
    let caret =
        |tree: &UiTree, text: &mut TextLayoutCache| tree.ime_query(id, text).unwrap().cursor_area();
    let before = caret(&tree, &mut text);
    let offset = tree.text_edit(id).unwrap().caret_utf16();
    assert!(offset > 1);
    assert!(tree.set_text_selection_utf16(id, [offset; 2]));
    assert!(caret(&tree, &mut text).y > before.y);
    assert!(tree.set_text_selection_utf16(id, [1; 2]));
    press(&mut tree, id, KeyCode::End);

    preedit(&mut tree, id, "中");
    press(&mut tree, id, KeyCode::Escape);
    assert_eq!(caret(&tree, &mut text), before);
    press(&mut tree, id, KeyCode::Character("x".into()));
    commit(&mut tree, id, "x");
    let after = caret(&tree, &mut text);
    undo(&mut tree, id);
    assert_eq!(caret(&tree, &mut text), before);
    redo(&mut tree, id);
    assert_eq!(caret(&tree, &mut text), after);
}

#[test]
fn external_text_replacement_invalidates_only_that_editors_history() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let first = field(&mut tree, "first", false);
    let second = field(&mut tree, "second", false);
    tree.append_child(root, first).unwrap();
    tree.append_child(root, second).unwrap();
    assert!(tree.set_focus_in(root, first));
    commit(&mut tree, root, "a");
    assert!(tree.set_focus_in(root, second));
    commit(&mut tree, root, "b");
    assert!(tree.paste_text(root, "c", ChangeSource::Keyboard));
    undo(&mut tree, root);
    assert_eq!(draft(&tree, second), "secondb");

    tree.node_mut(second)
        .and_then(|mut node| node.set_text("外"))
        .unwrap();
    redo(&mut tree, root);
    undo(&mut tree, root);
    assert_eq!(draft(&tree, second), "外");
    commit(&mut tree, root, "d");
    undo(&mut tree, root);
    assert_eq!(draft(&tree, second), "外");
    assert!(tree.set_focus_in(root, first));
    undo(&mut tree, root);
    assert_eq!(draft(&tree, first), "first");
}

fn bind(tree: &mut UiTree, id: NodeId, commit: CommitPolicy) {
    tree.set_write_bindings(
        id,
        &[(
            "value".into(),
            WriteBinding {
                path: PathId(7),
                commit,
            },
        )],
    );
}

#[test]
fn escape_reports_the_reason_for_a_text_session_cancel() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "original", false);
    bind(&mut tree, id, CommitPolicy::Session);
    assert!(tree.set_focus_in(id, id));
    commit(&mut tree, id, " edited");
    let _: Vec<_> = tree.drain_actions().collect();
    press(&mut tree, id, KeyCode::Escape);
    assert!(matches!(
        tree.pending_actions(),
        [UiAction::SetPath {
            phase: EditPhase::Cancel,
            reason: fret_core::ChangeReason::Escape,
            ..
        }]
    ));
    assert_eq!(draft(&tree, id), "original");
}

#[test]
fn secret_escape_in_a_modal_is_not_a_draft_or_emptiness_oracle() {
    use fret_core::{
        CueId, CueTrigger,
        input::CueSpec,
        semantics::{SemanticsFlags, SemanticsNode},
    };

    for clear_on_escape in [false, true] {
        for secret in ["", "x", "e\u{301}👩‍🚀"] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
            let id = field(&mut tree, "", false);
            tree.append_child(modal, id).unwrap();
            tree.node_mut(id)
                .unwrap()
                .set_semantics(Some(SemanticsNode::default().with(|node| {
                    node.flags = SemanticsFlags::SECRET;
                })))
                .unwrap();
            tree.set_text_input(
                id,
                Some(TextEditConfig::default().with(|config| {
                    config.clear_on_escape = clear_on_escape;
                })),
            );
            tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                root,
                Layer::new(modal, LayerKind::Modal).with(|layer| {
                    layer.dismiss_on_escape = true;
                    layer.initial_focus = Some(id);
                }),
            ))
            .unwrap();
            commit(&mut tree, root, secret);
            tree.set_cue_capacity(8);
            tree.set_cue(
                id,
                CueTrigger::ValueChange,
                Some(CueSpec {
                    cue: CueId("value".into()),
                    haptic: Default::default(),
                    param: None,
                }),
            );
            press(&mut tree, root, KeyCode::Escape);
            assert!(tree.drain_dismiss_attempts().next().is_none());
            assert_eq!(draft(&tree, id), "");
            assert_eq!(tree.is_text_editing(id), clear_on_escape);
            assert_eq!(
                tree.drain_cues().map(|cue| cue.trigger).collect::<Vec<_>>(),
                if clear_on_escape {
                    vec![CueTrigger::ValueChange]
                } else {
                    vec![]
                },
            );
        }
    }
}

#[test]
fn masked_edit_cues_depend_on_accepted_actions_not_changed_bytes_or_history() {
    use fret_core::{
        CueId, CueTrigger,
        input::CueSpec,
        semantics::{SemanticsFlags, SemanticsNode},
    };

    for private in [false, true] {
        for (text, changed) in [("", false), ("e\u{301}👩‍🚀", true)] {
            let mut tree = UiTree::new();
            let id = field(&mut tree, text, false);
            if private {
                tree.node_mut(id)
                    .unwrap()
                    .set_semantics(Some(SemanticsNode::default().with(|node| {
                        node.flags = SemanticsFlags::SECRET;
                    })))
                    .unwrap();
            }
            assert!(tree.set_focus_in(id, id));
            tree.set_cue_capacity(8);
            tree.set_cue(
                id,
                CueTrigger::ValueChange,
                Some(CueSpec {
                    cue: CueId("value".into()),
                    haptic: Default::default(),
                    param: None,
                }),
            );
            press(&mut tree, id, KeyCode::Backspace);
            undo(&mut tree, id);
            redo(&mut tree, id);
            let unchanged = draft(&tree, id).to_owned();
            assert!(tree.set_text_selection_utf16(id, [0, unchanged.encode_utf16().count()]));
            commit(&mut tree, id, &unchanged);
            let count = if private {
                4
            } else if changed {
                3
            } else {
                0
            };
            assert_eq!(
                tree.drain_cues().map(|cue| cue.trigger).collect::<Vec<_>>(),
                vec![CueTrigger::ValueChange; count],
            );
        }
    }
}

fn clipboard_shortcut(
    tree: &mut UiTree,
    id: NodeId,
    letter: &str,
) -> fret_core::input::ClipboardRequest {
    let modifiers = tree.shortcut_platform().primary_modifiers();
    let response = tree.dispatch(
        id,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character(letter.into()), modifiers),
            repeat: false,
        },
        Default::default(),
    );
    assert!(response.consumed);
    response.clipboard.unwrap()
}

#[test]
fn clipboard_completions_cannot_replay_across_document_revisions_with_the_same_selection() {
    for change in 0..6 {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "four tail", false);
        assert!(tree.set_focus_in(id, id));
        assert!(tree.set_text_selection_utf16(id, [0, 4]));
        let [copy, cut, paste] =
            ["c", "x", "v"].map(|letter| clipboard_shortcut(&mut tree, id, letter));
        let edit = tree.text_edit(id).unwrap();
        let before = edit.doc_revision();
        let range = edit.selection();
        assert_eq!(tree.clipboard_text(copy), Some("four"));
        assert_eq!(tree.clipboard_text(cut), Some("four"));

        match change {
            0 => tree.set_text_authoritative(id, "five tail").unwrap(),
            1 => tree.set_text_authoritative(id, "four tail").unwrap(),
            2 => {
                assert!(tree.set_text_selection_utf16(id, [1, 3]));
                assert!(tree.set_text_selection_utf16(id, [4, 0]));
            }
            3 => {
                preedit(&mut tree, id, "編");
                assert!(tree.discard_text_preedit(id, id));
            }
            4 => {
                tree.set_text_editing(id, false);
                assert!(!tree.is_text_editing(id));
                tree.set_text_editing(id, true);
                assert!(tree.is_text_editing(id));
            }
            _ => {
                assert!(tree.retire_occupant(id).is_some());
                assert!(tree.set_focus_in(id, id));
                tree.set_text_editing(id, true);
                assert!(tree.is_text_editing(id));
                assert!(tree.set_text_selection_utf16(id, [0, 4]));
            }
        }
        let edit = tree.text_edit(id).unwrap();
        assert!(edit.doc_revision() > before);
        assert_eq!(edit.selection(), range);
        assert_eq!(tree.clipboard_text(copy), None);
        assert_eq!(tree.clipboard_text(cut), None);
        assert!(!tree.confirm_clipboard_cut(cut));
        assert!(!tree.apply_clipboard_paste(paste, "stale"));

        let current = clipboard_shortcut(&mut tree, id, "x");
        assert!(tree.clipboard_text(current).is_some());
        assert!(tree.confirm_clipboard_cut(current));
        let current = clipboard_shortcut(&mut tree, id, "v");
        assert!(tree.apply_clipboard_paste(current, "new"));
        assert!(!tree.apply_clipboard_paste(current, "stale"));
        assert_eq!(draft(&tree, id), "new tail");
    }
}

#[test]
fn clipboard_paste_cannot_replay_a_byte_identical_replacement() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "text", false);
    assert!(tree.set_focus_in(id, id));
    let revision = tree.text_edit(id).unwrap().content_revision();
    let paste = clipboard_shortcut(&mut tree, id, "v");
    assert!(tree.apply_clipboard_paste(paste, ""));
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), revision);
    assert!(!tree.apply_clipboard_paste(paste, "stale"));
    assert_eq!(draft(&tree, id), "text");
}

#[test]
fn equal_semantic_set_value_commits_only_an_active_draft() {
    for policy in [
        CommitPolicy::Change,
        CommitPolicy::Blur,
        CommitPolicy::Enter,
        CommitPolicy::Session,
    ] {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "value", false);
        bind(&mut tree, id, policy);
        let revision = tree.text_edit(id).unwrap().doc_revision();
        assert!(tree.set_semantic_text_value(id, id, "value\n"));
        assert_eq!(tree.text_edit(id).unwrap().doc_revision(), revision);
        assert!(!tree.is_text_editing(id));
        assert!(tree.pending_actions().is_empty());

        assert!(tree.set_focus_in(id, id));
        let edit = tree.text_edit(id).unwrap();
        let revision = edit.doc_revision();
        let content = edit.content_revision();
        assert!(tree.set_semantic_text_value(id, id, "value"));
        let edit = tree.text_edit(id).unwrap();
        assert_eq!(edit.content_revision(), content);
        assert!(edit.doc_revision() > revision);
        assert_actions(
            &mut tree,
            id,
            &[(EditPhase::Commit, "value", ChangeSource::Programmatic)],
        );
    }
}

#[test]
fn semantic_set_value_finishes_the_existing_session_transaction() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "base", false);
    bind(&mut tree, id, CommitPolicy::Session);
    assert!(tree.set_focus_in(id, id));
    commit(&mut tree, id, " draft");
    assert!(tree.set_semantic_text_value(id, id, "base draft"));
    let [begin, live, commit]: [UiAction; 3] =
        tree.drain_actions().collect::<Vec<_>>().try_into().unwrap();
    let transaction = |action| match action {
        UiAction::SetPath { tx, phase, .. } => (tx, phase),
        other => panic!("unexpected action: {other:?}"),
    };
    let (tx, phase) = transaction(begin);
    assert_eq!(phase, EditPhase::Begin);
    assert_eq!(transaction(live), (tx, EditPhase::Live));
    assert_eq!(transaction(commit), (tx, EditPhase::Commit));
}

fn assert_actions(tree: &mut UiTree, id: NodeId, changes: &[(EditPhase, &str, ChangeSource)]) {
    let actions: Vec<_> = tree.drain_actions().collect();
    assert_eq!(actions.len(), changes.len());
    for (action, &(expected_phase, value, expected_source)) in actions.iter().zip(changes) {
        assert!(
            matches!(action, UiAction::SetPath { source, path: PathId(7), mode: EditMode::Absolute(current),
            phase, source_kind, channel: None, .. } if *source == id && *phase == expected_phase && *source_kind == expected_source && current.as_str() == Some(value))
        );
    }
}

#[test]
fn undo_and_redo_follow_each_binding_commit_policy() {
    use ChangeSource::{Keyboard, Programmatic};
    use EditPhase::{Begin, Commit, Live};

    for policy in [
        CommitPolicy::Change,
        CommitPolicy::Session,
        CommitPolicy::Blur,
        CommitPolicy::Enter,
    ] {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "a", false);
        bind(&mut tree, id, policy);
        assert!(tree.set_focus_in(id, id));
        commit(&mut tree, id, "b");
        commit(&mut tree, id, "c");
        undo(&mut tree, id);
        redo(&mut tree, id);
        match policy {
            CommitPolicy::Change => assert_actions(
                &mut tree,
                id,
                &[
                    (Commit, "ab", Keyboard),
                    (Commit, "abc", Keyboard),
                    (Commit, "a", Keyboard),
                    (Commit, "abc", Keyboard),
                ],
            ),
            CommitPolicy::Session => assert_actions(
                &mut tree,
                id,
                &[
                    (Begin, "a", Keyboard),
                    (Live, "ab", Keyboard),
                    (Live, "abc", Keyboard),
                    (Live, "a", Keyboard),
                    (Live, "abc", Keyboard),
                ],
            ),
            CommitPolicy::Enter | CommitPolicy::Blur => assert_actions(&mut tree, id, &[]),
        }
        if policy == CommitPolicy::Enter {
            press(&mut tree, id, KeyCode::Enter);
            assert_actions(&mut tree, id, &[(Commit, "abc", Keyboard)]);
        } else {
            tree.set_focus(None);
            if policy == CommitPolicy::Change {
                assert_actions(&mut tree, id, &[]);
            } else {
                assert_actions(&mut tree, id, &[(Commit, "abc", Programmatic)]);
            }
        }
    }
}

#[test]
fn escape_retires_the_composition_before_a_late_commit() {
    for (clear_preedit, tick) in [(false, false), (true, false), (true, true)] {
        let mut tree = UiTree::new();
        let input = field(&mut tree, "ab", false);
        bind(&mut tree, input, CommitPolicy::Change);
        assert!(tree.set_focus_in(input, input));
        commit(&mut tree, input, "c");
        assert_actions(
            &mut tree,
            input,
            &[(EditPhase::Commit, "abc", ChangeSource::Keyboard)],
        );
        assert!(tree.set_text_selection_utf16(input, [2, 1]));
        preedit(&mut tree, input, "仮");
        if clear_preedit {
            preedit(&mut tree, input, "");
        }
        if tick {
            let _ = tree.tick_animations(0.016);
        }
        press(&mut tree, input, KeyCode::Escape);
        assert!(tree.marked_range_utf16(input).is_none());
        assert!(!tree.text_commit_is_ime(input));
        assert!(
            !tree
                .dispatch(
                    input,
                    InputEvent::TextCommit("遅".into()),
                    Default::default()
                )
                .consumed
        );
        assert_eq!(draft(&tree, input), "abc");
        assert_eq!(
            tree.selected_range_utf16(input),
            Some(Utf16Range::new(1, 2))
        );
        assert_eq!(tree.text_edit(input).unwrap().caret_utf16(), 1);
        assert_actions(&mut tree, input, &[]);
        tree.resume_text_ime(input, input);
        assert!(
            tree.dispatch(
                input,
                InputEvent::TextCommit("d".into()),
                Default::default()
            )
            .consumed
        );
        assert_eq!(draft(&tree, input), "adc");
        undo(&mut tree, input);
        assert_eq!(draft(&tree, input), "abc");
        undo(&mut tree, input);
        assert_eq!(draft(&tree, input), "ab");
    }
}

#[test]
fn pointer_and_programmatic_blur_commit_preedit_after_escape_cancels() {
    use ChangeSource::{Keyboard, Mouse, Programmatic};

    for (policy, pointer, source) in [
        (CommitPolicy::Change, true, Mouse),
        (CommitPolicy::Blur, false, Programmatic),
    ] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let id = field(&mut tree, "漢😀字", false);
        let next = field(&mut tree, "", false);
        tree.append_child(root, id).unwrap();
        tree.append_child(root, next).unwrap();
        tree.node_mut(root)
            .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 180.0, 30.0)))
            .unwrap();
        tree.node_mut(id)
            .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 90.0, 30.0)))
            .unwrap();
        tree.node_mut(next)
            .and_then(|mut node| node.set_bounds(Rect::new(90.0, 0.0, 90.0, 30.0)))
            .unwrap();
        bind(&mut tree, id, policy);
        assert!(tree.set_focus_in(root, id));
        assert!(tree.set_text_selection_utf16(id, [3, 1]));
        preedit(&mut tree, root, "bei");
        press(&mut tree, root, KeyCode::Escape);
        assert!(tree.is_text_editing(id));
        assert_eq!(tree.marked_range_utf16(id), None);
        assert_eq!(draft(&tree, id), "漢😀字");
        assert_eq!(tree.text_edit(id).unwrap().caret_utf16(), 1);
        assert_actions(&mut tree, id, &[]);

        preedit(&mut tree, root, "bei");
        preedit(&mut tree, root, "北京");
        let origin = tree.capture_ime_commit(id).expect("composition stamp");
        assert_actions(&mut tree, id, &[]);
        if pointer {
            let _ = tree.dispatch(
                root,
                InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    button: PointerButton::Primary,
                    point: [120.0, 15.0],
                },
                Default::default(),
            );
        } else {
            assert!(tree.set_focus_in(root, next));
        }
        assert_eq!(tree.focused(), Some(next));
        assert!(!tree.is_text_editing(id));
        assert_eq!(tree.marked_range_utf16(id), None);
        assert_eq!(draft(&tree, id), "漢北京字");
        assert_actions(&mut tree, id, &[(EditPhase::Commit, "漢北京字", source)]);

        bind(&mut tree, next, CommitPolicy::Change);
        let selection = tree.selected_range_utf16(next);
        assert!(!tree.commit_ime_text(root, origin, "北京", Keyboard));
        assert!(
            !tree
                .dispatch(
                    root,
                    InputEvent::TextCommit("北京".into()),
                    Default::default()
                )
                .consumed
        );
        assert_eq!(draft(&tree, next), "");
        assert_eq!(tree.selected_range_utf16(next), selection);
        assert_actions(&mut tree, next, &[]);
        let typed = tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Character("b".into()), Modifiers::default()),
                repeat: false,
            },
            Default::default(),
        );
        assert!(typed.accepts_text);
        commit(&mut tree, root, "b");
        assert_eq!(draft(&tree, next), "b");
        assert_actions(&mut tree, next, &[(EditPhase::Commit, "b", Keyboard)]);

        assert!(tree.set_focus_in(root, id));
        undo(&mut tree, root);
        assert_eq!(draft(&tree, id), "漢😀字");
        assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 3)));
        assert_eq!(tree.text_edit(id).unwrap().caret_utf16(), 1);
        if policy == CommitPolicy::Change {
            assert_actions(&mut tree, id, &[(EditPhase::Commit, "漢😀字", Keyboard)]);
        }
    }
}

#[test]
fn window_blur_ends_preedit_and_rejects_late_text_and_commands() {
    let mut tree = UiTree::new();
    let field = field(&mut tree, "ab", false);
    assert!(tree.set_focus_in(field, field));
    assert!(tree.set_text_selection_utf16(field, [0, 1]));
    preedit(&mut tree, field, "仮");
    assert_eq!(draft(&tree, field), "仮b");
    assert!(
        tree.dispatch(field, InputEvent::WindowFocus(false), Default::default())
            .consumed
    );
    assert!(tree.is_text_editing(field));
    assert_eq!(tree.marked_range_utf16(field), None);
    assert_eq!(draft(&tree, field), "ab");
    for event in [
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        InputEvent::TextCommit("遅".into()),
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Delete, Modifiers::default()),
            repeat: false,
        },
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat: false,
        },
    ] {
        assert!(!tree.dispatch(field, event, Default::default()).consumed);
    }
    assert_eq!(
        tree.selected_range_utf16(field),
        Some(Utf16Range::new(0, 1))
    );
    let _ = tree.dispatch(field, InputEvent::WindowFocus(true), Default::default());
    commit(&mut tree, field, "確");
    assert_eq!(draft(&tree, field), "確b");
}

#[test]
fn secret_range_reads_word_keys_and_undo_do_not_expose_history() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};
    let mut tree = UiTree::new();
    let field = field(&mut tree, "abc def", false);
    tree.node_mut(field)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
            ))
        })
        .unwrap();
    assert!(tree.text_edit(field).unwrap().draft().is_empty());
    tree.set_text_authoritative_str(field, "abc def").unwrap();
    assert!(tree.set_focus_in(field, field));
    assert_eq!(
        tree.text_for_range_utf16(field, Utf16Range::new(0, 3)),
        None
    );
    let word = Modifiers {
        alt: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    key(
        &mut tree,
        field,
        KeyStroke::logical(KeyCode::Arrow(NavDirection::Left), word),
    );
    assert_eq!(tree.text_edit(field).unwrap().caret(), 6);
    key(&mut tree, field, KeyStroke::logical(KeyCode::Delete, word));
    assert_eq!(draft(&tree, field), "abc de");
    key(
        &mut tree,
        field,
        KeyStroke::logical(KeyCode::Backspace, word),
    );
    assert_eq!(draft(&tree, field), "abc d");
    let _ = tree.dispatch(field, InputEvent::WindowFocus(false), Default::default());
    let _ = tree.dispatch(field, InputEvent::WindowFocus(true), Default::default());
    undo(&mut tree, field);
    assert_eq!(draft(&tree, field), "abc d");
    commit(&mut tree, field, "Z");
    tree.set_focus(None);
    assert!(tree.set_focus_in(field, field));
    undo(&mut tree, field);
    assert_eq!(draft(&tree, field), "abc dZ");
}

#[test]
fn enter_clears_secret_undo_and_redo_without_discarding_the_draft() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};

    for policy in [CommitPolicy::Enter, CommitPolicy::Blur] {
        let mut tree = UiTree::new();
        let field = field(&mut tree, "a", false);
        tree.node_mut(field)
            .and_then(|mut node| {
                node.set_semantics(Some(
                    SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
                ))
            })
            .unwrap();
        assert!(tree.text_edit(field).unwrap().draft().is_empty());
        tree.set_text_authoritative_str(field, "a").unwrap();
        bind(&mut tree, field, policy);
        assert!(tree.set_focus_in(field, field));
        commit(&mut tree, field, "b");
        assert!(tree.paste_text(field, "c", ChangeSource::Keyboard));
        undo(&mut tree, field);
        assert_eq!(draft(&tree, field), "ab");

        press(&mut tree, field, KeyCode::Enter);
        assert_eq!(tree.is_text_editing(field), policy == CommitPolicy::Blur);
        tree.set_text_editing(field, true);
        redo(&mut tree, field);
        assert_eq!(draft(&tree, field), "ab", "{policy:?}");
        undo(&mut tree, field);
        assert_eq!(draft(&tree, field), "ab", "{policy:?}");

        commit(&mut tree, field, "d");
        undo(&mut tree, field);
        assert_eq!(draft(&tree, field), "ab", "{policy:?}");
    }
}

#[test]
fn every_single_line_insertion_strips_breaks_and_preserves_ime_selection() {
    let mut tree = UiTree::new();
    let text = "A\n\r\u{2028}💖\u{2029}\u{85}\u{b}\u{c}B";
    let id = field(&mut tree, "", false);
    assert!(tree.set_focus_in(id, id));
    commit(&mut tree, id, text);
    assert_eq!(draft(&tree, id), "A💖B");
    assert!(tree.paste_text(id, text, ChangeSource::Keyboard));
    assert_eq!(draft(&tree, id), "A💖BA💖B");
    assert!(
        tree.dispatch(
            id,
            InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16: Some(Utf16Range::new(4, 6)),
            },
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.marked_range_utf16(id), Some(Utf16Range::new(8, 12)));
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(9, 11)));
    assert!(tree.replace_text_in_range_utf16(
        id,
        id,
        Utf16Range::new(8, 12),
        text,
        ChangeSource::Keyboard
    ));
    assert_eq!(draft(&tree, id), "A💖BA💖BA💖B");
    assert!(tree.edit_semantic_text_utf16(id, id, Utf16Range::new(0, 4), "X\u{2028}Y"));
    assert_eq!(draft(&tree, id), "XYA💖BA💖B");
    let multi = field(&mut tree, "", true);
    assert!(tree.set_focus_in(multi, multi));
    commit(&mut tree, multi, text);
    assert_eq!(draft(&tree, multi), text);
}

#[test]
fn unknown_editor_shortcuts_do_not_move_or_delete_text() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "keep me", false);
    assert!(tree.set_focus_in(id, id));
    assert!(tree.set_text_selection_utf16(id, [2; 2]));
    let unsupported = Modifiers {
        ctrl: true,
        alt: true,
        ..Default::default()
    };
    for code in [
        KeyCode::Arrow(NavDirection::Left),
        KeyCode::Backspace,
        KeyCode::Delete,
    ] {
        assert!(
            !tree
                .dispatch(
                    id,
                    InputEvent::KeyDown {
                        stroke: KeyStroke::logical(code, unsupported),
                        repeat: false
                    },
                    Default::default()
                )
                .consumed
        );
    }
    assert_eq!(draft(&tree, id), "keep me");
    assert_eq!(tree.text_edit(id).unwrap().caret(), 2);
}

#[test]
fn secret_revision_and_baseline_track_equal_length_edits_and_history() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};

    let mut tree = UiTree::new();
    let id = field(&mut tree, "abc", false);
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
        ))
        .unwrap();
    assert!(tree.text_edit(id).unwrap().draft().is_empty());
    tree.set_text_authoritative_str(id, "abc").unwrap();
    assert!(tree.set_focus_in(id, id));
    assert!(tree.mark_secret_baseline(id));
    let initial = tree.text_edit(id).unwrap().content_revision();
    assert!(tree.text_edit(id).unwrap().matches_secret_baseline());
    let primary = tree.shortcut_platform().primary_modifiers();
    key(
        &mut tree,
        id,
        KeyStroke::logical(KeyCode::Character("a".into()), primary),
    );
    assert!(tree.paste_text(id, "xyz", ChangeSource::Keyboard));
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), initial + 1);
    assert!(!tree.text_edit(id).unwrap().matches_secret_baseline());
    undo(&mut tree, id);
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), initial + 2);
    assert!(tree.text_edit(id).unwrap().matches_secret_baseline());
    redo(&mut tree, id);
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), initial + 3);
    assert!(!tree.text_edit(id).unwrap().matches_secret_baseline());
    tree.node_mut(id).unwrap().set_text("abc").unwrap();
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), initial + 4);
    assert!(tree.text_edit(id).unwrap().matches_secret_baseline());
    tree.node_mut(id).unwrap().set_text("abc").unwrap();
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), initial + 4);
    press(&mut tree, id, KeyCode::Backspace);
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), initial + 5);
    assert!(!tree.text_edit(id).unwrap().matches_secret_baseline());
    commit(&mut tree, id, "c");
    assert_eq!(tree.text_edit(id).unwrap().content_revision(), initial + 6);
    assert!(tree.text_edit(id).unwrap().matches_secret_baseline());
}

#[test]
fn single_line_enter_submits_with_lock_keys_but_not_shift() {
    for (modifiers, submits) in [
        (
            Modifiers {
                caps_lock: true,
                ..Default::default()
            },
            true,
        ),
        (
            Modifiers {
                num_lock: true,
                ..Default::default()
            },
            true,
        ),
        (
            Modifiers {
                caps_lock: true,
                num_lock: true,
                ..Default::default()
            },
            true,
        ),
        (
            Modifiers {
                shift: true,
                caps_lock: true,
                num_lock: true,
                ..Default::default()
            },
            false,
        ),
    ] {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "abc", false);
        tree.set_event_actions(id, &[(fret_core::EventKind::Submit, ActionId(42))]);
        assert!(tree.set_focus_in(id, id));
        key(&mut tree, id, KeyStroke::logical(KeyCode::Enter, modifiers));
        assert_eq!(
            tree.drain_actions().any(|action| matches!(
                action,
                UiAction::Trigger {
                    action: ActionId(42),
                    ..
                }
            )),
            submits
        );
    }
}

#[test]
fn read_only_toggle_resumes_text_editing_on_focused_editor_without_reviving_ime() {
    // Case 1: active composition cancelled by READ_ONLY stays guarded against stale commits,
    // while fresh composition and keyboard typing immediately work after READ_ONLY clears.
    let mut tree = UiTree::new();
    let id = field(&mut tree, "hello", false);
    assert!(tree.set_focus_in(id, id));
    preedit(&mut tree, id, "あ");
    let stale_ime = tree.capture_ime_commit(id).expect("preedit token");

    tree.set_pseudo_state(id, fret_core::PseudoState::READ_ONLY, true);
    assert!(!tree.is_text_editing(id));
    assert_eq!(tree.focused(), Some(id));

    tree.set_pseudo_state(id, fret_core::PseudoState::READ_ONLY, false);
    assert_eq!(tree.focused(), Some(id));
    assert!(tree.is_text_editing(id));
    assert!(!tree.commit_ime_text(id, stale_ime, "あ", ChangeSource::Keyboard));
    assert!(
        !tree
            .dispatch(
                id,
                InputEvent::TextCommit("stale".into()),
                Default::default()
            )
            .consumed
    );

    preedit(&mut tree, id, "漢");
    assert_eq!(draft(&tree, id), "hello漢");
    commit(&mut tree, id, "漢");
    assert_eq!(draft(&tree, id), "hello漢");

    // Case 2: non-composing focused editor immediately accepts direct TextCommit after READ_ONLY clears.
    let mut plain = UiTree::new();
    let plain_id = field(&mut plain, "hi", false);
    assert!(plain.set_focus_in(plain_id, plain_id));
    plain.set_pseudo_state(plain_id, fret_core::PseudoState::READ_ONLY, true);
    assert!(!plain.is_text_editing(plain_id));
    plain.set_pseudo_state(plain_id, fret_core::PseudoState::READ_ONLY, false);
    assert!(plain.is_text_editing(plain_id));
    commit(&mut plain, plain_id, "!");
    assert_eq!(draft(&plain, plain_id), "hi!");
}

#[test]
fn change_and_unbound_text_editors_keep_accepting_typing_and_ime_after_enter() {
    for policy in [Some(CommitPolicy::Change), Some(CommitPolicy::Enter), None] {
        let mut tree = UiTree::new();
        let id = field(&mut tree, "abc", false);
        if let Some(policy) = policy {
            bind(&mut tree, id, policy);
        }
        assert!(tree.set_focus_in(id, id));
        press(&mut tree, id, KeyCode::Enter);
        assert_eq!(tree.focused(), Some(id));
        assert_eq!(
            tree.is_text_editing(id),
            policy == Some(CommitPolicy::Change)
        );

        commit(&mut tree, id, "d");
        assert!(tree.is_text_editing(id));
        assert_eq!(draft(&tree, id), "abcd");

        preedit(&mut tree, id, "漢");
        assert_eq!(draft(&tree, id), "abcd漢");
    }
}

#[test]
fn earlier_change_writeback_preserves_newer_draft_undo_and_ime() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "a", false);
    bind(&mut tree, id, CommitPolicy::Change);
    assert!(tree.set_focus_in(id, id));

    commit(&mut tree, id, "b");
    commit(&mut tree, id, "c");
    assert_eq!(draft(&tree, id), "abc");
    preedit(&mut tree, id, "漢");
    assert_eq!(draft(&tree, id), "abc漢");

    // Host publishes accepted value from the first commit ("ab") while "abc" is still in flight.
    assert!(
        !tree
            .node_mut(id)
            .unwrap()
            .apply_property("value", &"ab".into())
    );
    assert_eq!(draft(&tree, id), "abc漢");
    assert!(tree.marked_range_utf16(id).is_some());

    // Finish IME, then verify undo history is still intact and a fresh authoritative write replaces it.
    commit(&mut tree, id, "字");
    assert_eq!(draft(&tree, id), "abc字");
    undo(&mut tree, id);
    assert_eq!(draft(&tree, id), "abc");

    // A genuinely external value not in pending echoes still replaces authoritatively.
    assert!(
        tree.node_mut(id)
            .unwrap()
            .apply_property("value", &"server".into())
    );
    assert_eq!(draft(&tree, id), "server");
}

#[test]
fn clear_linked_text_preserves_ime_and_focus_revision_when_already_focused() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = field(&mut tree, "query", false);
    // Match SearchInput's clear_hit wrapper: non-focusable pointer target linked via clear-text.
    let clear = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.append_child(root, editor).unwrap();
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 200.0, 40.0))
        .unwrap();
    tree.node_mut(editor)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 140.0, 40.0))
        .unwrap();
    tree.node_mut(clear)
        .unwrap()
        .set_bounds(Rect::new(150.0, 0.0, 40.0, 40.0))
        .unwrap();
    tree.set_text_clear_target(clear, Some(editor));
    assert!(tree.set_focus_in(root, editor));

    preedit(&mut tree, root, "漢");
    let token = tree.capture_ime_commit(editor).expect("ime token");
    let rev_before = tree.focus_revision_for_seat(fret_core::SeatId::PRIMARY);

    let click_clear = |tree: &mut UiTree| {
        let down = InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: [170.0, 20.0],
        };
        let up = InputEvent::PointerUp {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: [170.0, 20.0],
        };
        let _ = tree.dispatch(root, down, Default::default());
        let _ = tree.dispatch(root, up, Default::default());
    };
    click_clear(&mut tree);

    // During IME composition, clicking the clear button must keep the marked text and IME token valid.
    assert_eq!(tree.focused(), Some(editor));
    assert_eq!(
        tree.focus_revision_for_seat(fret_core::SeatId::PRIMARY),
        rev_before
    );
    assert!(tree.marked_range_utf16(editor).is_some());
    assert!(tree.commit_ime_text(root, token, "漢字", ChangeSource::Keyboard));
    assert_eq!(draft(&tree, editor), "query漢字");

    // Once composition settles, clicking clear clears the draft without disturbing focus_revision.
    click_clear(&mut tree);
    assert_eq!(draft(&tree, editor), "");
    assert_eq!(tree.focused(), Some(editor));
    assert_eq!(
        tree.focus_revision_for_seat(fret_core::SeatId::PRIMARY),
        rev_before
    );
}

fn bind_value(tree: &mut UiTree, id: NodeId, commit: CommitPolicy) {
    tree.set_write_bindings(
        id,
        &[(
            "value".into(),
            WriteBinding {
                path: PathId(7),
                commit,
            },
        )],
    );
}

fn history_key(stroke: KeyStroke) -> InputEvent {
    InputEvent::KeyDown {
        stroke,
        repeat: false,
    }
}

#[test]
fn matching_binding_echo_preserves_undo_but_identical_authority_resets_it() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "abc", false);
    assert!(tree.set_focus_in(id, id));
    bind_value(&mut tree, id, CommitPolicy::Change);
    let undo = KeyStroke::logical(
        KeyCode::Character("z".into()),
        tree.shortcut_platform().primary_modifiers(),
    );
    assert!(tree.paste_text(id, "!", ChangeSource::Keyboard));
    let revision = tree.text_edit(id).unwrap().doc_revision();
    assert!(
        !tree
            .node_mut(id)
            .unwrap()
            .apply_property("value", &UiValue::from("abc!"))
    );
    assert_eq!(tree.text_edit(id).unwrap().doc_revision(), revision);
    assert!(
        tree.dispatch(id, history_key(undo.clone()), Default::default())
            .consumed
    );
    assert_eq!(tree.text_edit(id).unwrap().draft(), "abc");

    assert!(tree.paste_text(id, "!", ChangeSource::Keyboard));
    tree.node_mut(id).unwrap().set_text("abc!").unwrap();
    assert!(
        tree.dispatch(id, history_key(undo), Default::default())
            .consumed
    );
    assert_eq!(tree.text_edit(id).unwrap().draft(), "abc!");
}

#[derive(Clone)]
struct Snapshot {
    text: String,
    selection: [Caret; 2],
}

impl Snapshot {
    fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            selection: [Caret {
                byte: text.len(),
                affinity: Affinity::Downstream,
            }; 2],
        }
    }

    fn span(&self) -> Range<usize> {
        let [a, b] = self.selection.map(|caret| caret.byte);
        a.min(b)..a.max(b)
    }

    fn splice(&mut self, span: Range<usize>, text: &str) -> Range<usize> {
        let inserted = span.start..span.start + text.len();
        self.text.replace_range(span, text);
        let caret = self
            .text
            .grapheme_indices(true)
            .map(|(byte, _)| byte)
            .find(|&byte| byte >= inserted.end)
            .unwrap_or(self.text.len());
        self.selection = [Caret {
            byte: caret,
            affinity: Affinity::Downstream,
        }; 2];
        inserted
    }
}

#[derive(Clone, Copy, Debug)]
enum Operation<'a> {
    Select(usize, usize),
    Paste(&'a str),
    Preedit(&'a str),
    CommitIme(&'a str),
    CancelIme,
    Undo,
    Redo,
    Replace(&'a str),
    AdoptPreedit,
    Retire,
    Begin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefIme {
    Idle,
    Superseded,
    Retired,
}

struct ReferenceEditor {
    draft: Snapshot,
    marked: Option<(Snapshot, Range<usize>)>,
    ime: RefIme,
    undo: Vec<(Snapshot, Snapshot)>,
    redo: Vec<(Snapshot, Snapshot)>,
    baseline: String,
    editing: bool,
    published: Option<String>,
    actions: Vec<(EditPhase, String)>,
}

impl ReferenceEditor {
    fn new(text: &str) -> Self {
        Self {
            draft: Snapshot::new(text),
            marked: None,
            ime: RefIme::Idle,
            undo: Vec::new(),
            redo: Vec::new(),
            baseline: text.to_owned(),
            editing: true,
            published: None,
            actions: Vec::new(),
        }
    }

    fn publish(&mut self) {
        if self.published.is_none() {
            self.actions.push((EditPhase::Begin, self.baseline.clone()));
            self.published = Some(self.baseline.clone());
        }
        self.actions
            .push((EditPhase::Live, self.draft.text.clone()));
    }

    fn record(&mut self, before: Snapshot) {
        if before.text != self.draft.text {
            self.undo.push((before, self.draft.clone()));
            self.redo.clear();
            self.publish();
        }
    }

    fn authoritative(&mut self, text: &str) {
        let had_mark = self.marked.is_some();
        let previous = self
            .marked
            .take()
            .map_or(self.draft.selection, |(before, _)| before.selection);
        if had_mark && self.ime != RefIme::Retired {
            self.ime = RefIme::Superseded;
        }
        self.baseline = text.to_owned();
        self.draft = Snapshot::new(text);
        if self.editing {
            self.draft.selection = previous.map(|caret| Caret {
                byte: text
                    .grapheme_indices(true)
                    .map(|(byte, _)| byte)
                    .chain([text.len()])
                    .take_while(|&byte| byte <= caret.byte)
                    .last()
                    .unwrap(),
                affinity: caret.affinity,
            });
        }
        self.undo.clear();
        self.redo.clear();
    }

    // Acceptance and whether the operation created a document revision.
    fn step(&mut self, op: Operation<'_>) -> (bool, bool) {
        match op {
            Operation::Select(a, b) => {
                let text = &self.draft.text;
                let endpoint = |units, affinity| {
                    text.grapheme_indices(true)
                        .map(|(byte, _)| byte)
                        .chain([text.len()])
                        .find(|&byte| text[..byte].encode_utf16().count() == units)
                        .map(|byte| Caret { byte, affinity })
                };
                let (Some(anchor), Some(focus)) = (
                    endpoint(a, Affinity::Upstream),
                    endpoint(b, Affinity::Downstream),
                ) else {
                    return (false, false);
                };
                self.draft.selection = [anchor, focus];
            }
            Operation::Paste(text) => {
                let before = self.draft.clone();
                self.draft.splice(before.span(), text);
                self.record(before);
            }
            Operation::Preedit(text) => {
                if self.ime == RefIme::Retired {
                    return (false, false);
                }
                let (before, span) = self
                    .marked
                    .take()
                    .unwrap_or_else(|| (self.draft.clone(), self.draft.span()));
                self.marked = Some((before, self.draft.splice(span, text)));
                self.ime = RefIme::Idle;
            }
            Operation::CommitIme(text) => {
                if let Some((before, span)) = self.marked.take() {
                    self.draft.splice(span, text);
                    self.record(before);
                    self.ime = RefIme::Idle;
                } else if self.editing && self.ime == RefIme::Idle {
                    let before = self.draft.clone();
                    self.draft.splice(before.span(), text);
                    self.record(before);
                } else {
                    return (false, false);
                }
            }
            Operation::CancelIme => {
                let Some((before, _)) = self.marked.take() else {
                    return (false, false);
                };
                self.draft = before;
                self.ime = RefIme::Idle;
            }
            Operation::Undo => {
                let Some((before, after)) = self.undo.pop() else {
                    return (true, false);
                };
                self.draft = before.clone();
                self.redo.push((before, after));
                self.publish();
            }
            Operation::Redo => {
                let Some((before, after)) = self.redo.pop() else {
                    return (true, false);
                };
                self.draft = after.clone();
                self.undo.push((before, after));
                self.publish();
            }
            Operation::Replace(text) => self.authoritative(text),
            Operation::AdoptPreedit => self.authoritative(&self.draft.text.clone()),
            Operation::Retire => {
                self.editing = false;
                if let Some(begin_baseline) = self.published.take() {
                    self.actions.push((EditPhase::Cancel, begin_baseline));
                }
                self.ime = RefIme::Retired;
                self.authoritative(&self.baseline.clone());
            }
            Operation::Begin => {
                self.editing = true;
                return (true, false);
            }
        }
        (true, true)
    }
}

#[test]
fn editor_matches_snapshot_reference_across_scripts() {
    use Operation::*;
    for suffix in ["asciiz", "שלום", "العربية", "👩‍🚀"] {
        let a = format!("A😀e\u{301}{suffix}");
        let end = a.encode_utf16().count();
        let mut tree = UiTree::new();
        let id = field(&mut tree, &a, false);
        assert!(tree.set_focus_in(id, id));
        bind_value(&mut tree, id, CommitPolicy::Session);
        let mut model = ReferenceEditor::new(&a);
        let primary = tree.shortcut_platform().primary_modifiers();
        let mut retired_revision = None;
        for op in [
            Select(2, 3),
            Select(4, 5),
            Select(end, 5),
            Paste("אב"),
            Paste("é"),
            Undo,
            Undo,
            Redo,
            Paste("👩‍🚀"),
            Redo,
            Preedit("ni"),
            Preedit("你"),
            Preedit("你"),
            CommitIme("你"),
            Undo,
            Redo,
            Preedit("試"),
            CancelIme,
            CommitIme("typed"),
            Undo,
            Preedit("文"),
            AdoptPreedit,
            CancelIme,
            CommitIme("late"),
            Undo,
            Preedit("新"),
            CommitIme("新"),
            Undo,
            Replace("é"),
            Retire,
            Replace("B"),
            Begin,
            CommitIme("old A"),
            Retire,
            Replace(&a),
            Begin,
            CommitIme("old B"),
        ] {
            let edit = tree.text_edit(id).unwrap();
            let before = edit.draft().to_owned();
            let (revision, content, incarnation) = (
                edit.doc_revision(),
                edit.content_revision(),
                edit.editor_incarnation(),
            );
            let (accepted, revised) = model.step(op);
            let observed = match op {
                Select(a, b) => tree.validate_and_apply_text_selection(
                    id,
                    revision,
                    (a, Affinity::Upstream),
                    (b, Affinity::Downstream),
                ),
                Paste(text) => tree.paste_text(id, text, ChangeSource::Keyboard),
                Preedit(text) => {
                    tree.dispatch(
                        id,
                        InputEvent::ImePreedit {
                            text: text.into(),
                            selection_utf16: None,
                        },
                        Default::default(),
                    )
                    .consumed
                }
                CommitIme(text) => {
                    tree.dispatch(id, InputEvent::TextCommit(text.into()), Default::default())
                        .consumed
                }
                CancelIme => tree.discard_text_preedit(id, id),
                Undo | Redo => {
                    tree.dispatch(
                        id,
                        history_key(KeyStroke::logical(
                            KeyCode::Character("z".into()),
                            Modifiers {
                                shift: matches!(op, Redo),
                                ..primary
                            },
                        )),
                        Default::default(),
                    )
                    .consumed
                }
                Replace(text) => tree.set_text_authoritative(id, text).is_ok(),
                AdoptPreedit => tree.set_text_authoritative(id, before.as_str()).is_ok(),
                Retire => {
                    retired_revision = Some(revision);
                    assert!(tree.retire_occupant(id).is_some());
                    assert!(
                        tree.text_ime_epoch(id).is_some()
                            && tree.text_edit(id).unwrap().editor_incarnation() > incarnation
                    );
                    assert!(tree.text_edit(id).unwrap().config().is_some());
                    assert!(!tree.is_text_editing(id));
                    assert!(!tree.validate_and_apply_text_selection(
                        id,
                        revision,
                        (0, Affinity::Upstream),
                        (0, Affinity::Downstream),
                    ));
                    assert!(!tree.discard_text_preedit(id, id));
                    assert!(
                        !tree
                            .dispatch(
                                id,
                                InputEvent::TextCommit("late".into()),
                                Default::default()
                            )
                            .consumed
                    );
                    true
                }
                Begin => {
                    tree.set_text_editing(id, true);
                    tree.is_text_editing(id)
                }
            };
            let edit = tree.text_edit(id).unwrap();
            assert_eq!(observed, accepted, "{suffix} {op:?}");
            assert_eq!(edit.draft(), model.draft.text, "{suffix} {op:?}");
            assert_eq!(
                edit.visual_selection(),
                model.draft.selection,
                "{suffix} {op:?}"
            );
            assert_eq!(
                tree.marked_range_utf16(id),
                model.marked.as_ref().map(|(_, span)| {
                    let units = |byte| model.draft.text[..byte].encode_utf16().count();
                    Utf16Range::new(units(span.start), units(span.end))
                }),
                "{suffix} {op:?}"
            );
            assert_eq!(edit.is_editing(), model.editing, "{suffix} {op:?}");
            assert_eq!(
                edit.doc_revision().cmp(&revision),
                if revised {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                },
                "{suffix} {op:?}"
            );
            assert_eq!(
                edit.content_revision(),
                content + u64::from(before != model.draft.text),
                "{suffix} {op:?}"
            );
            assert_eq!(
                edit.editor_incarnation() > incarnation,
                matches!(op, Retire)
            );
            let actions = tree
                .drain_actions()
                .map(|action| match action {
                    UiAction::SetPath {
                        phase,
                        mode: EditMode::Absolute(value),
                        ..
                    } => (phase, value.as_str().unwrap().to_owned()),
                    other => panic!("unexpected action: {other:?}"),
                })
                .collect::<Vec<_>>();
            assert_eq!(
                actions,
                std::mem::take(&mut model.actions),
                "{suffix} {op:?}"
            );
            if let Some(stale) = retired_revision {
                assert!(!tree.validate_and_apply_text_selection(
                    id,
                    stale,
                    (0, Affinity::Downstream),
                    (0, Affinity::Upstream)
                ));
            }
        }
    }
}

#[test]
fn revision_and_epoch_guard_a_deferred_commit() {
    let mut tree = UiTree::new();
    let id = field(&mut tree, "x😀y", false);
    assert!(tree.set_focus_in(id, id));
    bind_value(&mut tree, id, CommitPolicy::Session);
    let preedit = |tree: &mut UiTree, id, text: &str| {
        tree.dispatch(
            id,
            InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16: None,
            },
            Default::default(),
        )
        .consumed
    };
    assert!(tree.set_text_selection_utf16(id, [3, 1]));
    assert!(preedit(&mut tree, id, "文"));
    let mark_revision = tree.text_edit(id).unwrap().doc_revision();
    assert!(preedit(&mut tree, id, ""));
    let restored = tree.text_edit(id).unwrap();
    assert!(restored.doc_revision() > mark_revision);
    assert_eq!(restored.draft(), "x😀y");
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 3)));
    assert!(tree.pending_actions().is_empty());
    let epoch = tree.text_ime_epoch(id).unwrap();
    let pending = tree.capture_ime_commit(id).expect("pending composition");

    let stroke = KeyStroke::logical(KeyCode::Home, Default::default());
    assert!(
        tree.dispatch(
            id,
            InputEvent::KeyDown {
                stroke,
                repeat: false
            },
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(0, 0)));
    let edit = tree.text_edit(id).unwrap();
    let revision = edit.doc_revision();
    let selection = edit.visual_selection();
    assert_ne!(tree.text_ime_epoch(id), Some(epoch));
    assert!(!tree.commit_ime_text(id, pending, "late", ChangeSource::Keyboard));
    assert!(
        !tree
            .dispatch(
                id,
                InputEvent::TextCommit("late".into()),
                Default::default()
            )
            .consumed
    );
    assert!(!tree.discard_text_preedit(id, id));
    let edit = tree.text_edit(id).unwrap();
    assert_eq!(edit.doc_revision(), revision);
    assert_eq!(edit.draft(), "x😀y");
    assert_eq!(edit.visual_selection(), selection);
    assert!(tree.pending_actions().is_empty());

    assert!(tree.insert_text(id, id, "n", ChangeSource::Keyboard));
    assert_eq!(tree.text_edit(id).unwrap().draft(), "nx😀y");
    assert!(preedit(&mut tree, id, "新"));
    assert!(preedit(&mut tree, id, ""));
    let fresh = tree.capture_ime_commit(id).expect("new composition");
    assert!(!tree.commit_ime_text(id, pending, "late", ChangeSource::Keyboard));
    assert!(tree.commit_ime_text(id, fresh, "新", ChangeSource::Keyboard));
    assert!(!tree.commit_ime_text(id, fresh, "again", ChangeSource::Keyboard));
    assert_eq!(tree.text_edit(id).unwrap().draft(), "n新x😀y");
}

mod settlement;
