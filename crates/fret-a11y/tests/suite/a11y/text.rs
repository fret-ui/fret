use crate::fixtures::{access_id, node, request, spawn_box, spawn_input, update};
use accesskit_consumer::Tree;
use fret_a11y::accesskit::{
    Action, ActionData, Role, TextPosition, TextSelection, TreeId, TreeUpdate,
};
use fret_a11y::{Accessibility, ActionResult};
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::semantics::{SemanticsActions, SemanticsFlags, SemanticsNode, SemanticsRole};
use fret_core::text::{Blob, GenericFamily, TextLayoutCache};
use fret_core::{
    ActionId, ChangeSource, CommitPolicy, EditMode, EditPhase, InputEvent, NodeKind, NodeStyle,
    PathId, PseudoState, UiAction, UiTree, WriteBinding,
};
use fret_render::{DrawList, Rect};
use std::sync::Arc;

#[test]
fn accessibility_projects_wrapped_text_before_any_paint_extraction() {
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, "AA\nAA\nAA");
    let _ = tree.node_mut(input).is_ok_and(|mut node| {
        node.apply_property("width", &fret_core::UiValue::Length(Length::Px(160.0)))
    });
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut text, 1.0));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let published = update(&mut bridge, &tree, root, &mut text);
    let runs: Vec<_> = node(&published, access_id(&bridge, input))
        .children()
        .iter()
        .map(|&id| node(&published, id))
        .collect();
    assert_eq!(runs.len(), 3);
    assert!(runs.iter().all(|run| run.role() == Role::TextRun));
    assert_eq!(
        runs.iter()
            .filter_map(|run| run.value())
            .collect::<String>(),
        "AA\nAA\nAA"
    );
    assert!(runs[2].bounds().unwrap().y0 > runs[0].bounds().unwrap().y0);
}

#[test]
fn typing_retires_only_changed_line_ids_and_updates_geometry() {
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
    use fret_core::text::TextEditConfig;

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, "ac\nnorth");
    tree.set_text_input(
        input,
        Some(TextEditConfig::default().with(|c| c.multiline = true)),
    );
    tree.node_mut(input)
        .and_then(|mut node| node.edit_style(|s| s.width = Length::Px(240.0)))
        .unwrap();
    assert!(tree.set_focus_in(root, input));
    assert!(tree.set_text_selection_utf16(input, [1; 2]));
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let viewport = ViewportMetrics::new([240.0, 100.0]);
    tree.layout(LayoutPass::new(viewport).with_text(&mut text, 1.0));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let &[mut first, second] = node(&initial, access_id(&bridge, input)).children() else {
        panic!("expected two source lines");
    };
    assert_eq!(node(&initial, second).value(), Some("north"));
    let mut right = node(&initial, first).bounds().unwrap().x1;
    let mut source = String::from("ac\n");
    for (i, ch) in "WifXY".chars().enumerate() {
        assert!(
            tree.dispatch(
                root,
                InputEvent::TextCommit(ch.to_string().into()),
                Default::default()
            )
            .consumed
        );
        tree.layout(LayoutPass::new(viewport).with_text(&mut text, 1.0));
        source.insert(i + 1, ch);
        let delta = update(&mut bridge, &tree, root, &mut text);
        let &[new_first, new_second] = node(&delta, access_id(&bridge, input)).children() else {
            panic!("expected two source lines");
        };
        assert!(![first, second].contains(&new_first));
        assert_eq!(new_second, second);
        first = new_first;
        assert!(!delta.nodes.iter().any(|(id, _)| *id == second));
        let run = node(&delta, first);
        assert_eq!(run.value(), Some(source.as_str()));
        let positions = run.character_positions().unwrap();
        let widths = run.character_widths().unwrap();
        assert_eq!(positions.len(), i + 4);
        assert_eq!(positions.len(), widths.len());
        assert!(widths[i + 1] > 0.0);
        assert!(positions[i + 2] > positions[i + 1]);
        assert!(run.bounds().unwrap().x1 > right);
        right = run.bounds().unwrap().x1;
    }
}

#[test]
fn bidi_runs_have_individual_boxes_and_a_trailing_newline_has_a_phantom_run() {
    use fret_a11y::accesskit::TextDirection;
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
    use fret_core::text::TextEditConfig;

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let value = "AZ אבג cd\r\n";
    let input = spawn_input(&mut tree, root, value);
    tree.set_text_input(
        input,
        Some(TextEditConfig::default().with(|c| c.multiline = true)),
    );
    tree.node_mut(input)
        .and_then(|mut node| node.edit_style(|s| s.width = Length::Px(240.0)))
        .unwrap();
    assert!(tree.set_focus_in(root, input));
    let end = value.encode_utf16().count();
    assert!(tree.set_text_selection_utf16(input, [end; 2]));
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])).with_text(&mut text, 1.0));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let field = node(&initial, access_id(&bridge, input));
    let &[left, rtl, right, phantom] = field.children() else {
        panic!("expected three directional runs and an empty trailing run");
    };
    let [left, rtl, right, empty] = [left, rtl, right, phantom].map(|id| node(&initial, id));
    assert_eq!(rtl.value(), Some("אבג"));
    assert_eq!(rtl.text_direction(), Some(TextDirection::RightToLeft));
    assert_eq!(left.text_direction(), Some(TextDirection::LeftToRight));
    assert_eq!(rtl.character_lengths(), &[2; 3]);
    let rtl_box = rtl.bounds().unwrap();
    assert!(left.bounds().unwrap().x1 <= rtl_box.x0 + 0.01);
    assert!(rtl_box.x1 <= right.bounds().unwrap().x0 + 0.01);
    let positions = rtl.character_positions().unwrap();
    let widths = rtl.character_widths().unwrap();
    assert!(positions.windows(2).all(|w| w[0] < w[1]));
    assert!((f64::from(positions[2] + widths[2]) - rtl_box.width()).abs() < 0.01);
    assert_eq!(right.character_lengths().last(), Some(&2));
    assert_eq!(right.next_on_line(), None);
    assert_eq!(empty.value(), Some(""));
    assert!(empty.bounds().unwrap().y0 > rtl_box.y0);
    assert_eq!(
        field.text_selection().unwrap().focus,
        TextPosition {
            node: phantom,
            character_index: 0
        }
    );
}

#[test]
fn bidi_selection_has_separate_boxes_for_visually_disjoint_ltr_runs() {
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let value = "AZ אבג 123 cd";
    let input = spawn_input(&mut tree, root, value);
    tree.node_mut(input)
        .and_then(|mut node| node.edit_style(|s| s.width = Length::Px(240.0)))
        .unwrap();
    assert!(tree.set_focus_in(root, input));
    let digit_start = value[..value.find("123").unwrap()].encode_utf16().count();
    assert!(tree.set_text_selection_utf16(input, [digit_start, value.encode_utf16().count()]));

    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])).with_text(&mut text, 1.25));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let consumer = Tree::new(initial, true);
    let get = |id| {
        consumer
            .state()
            .node_by_tree_local_id(id, TreeId::ROOT)
            .unwrap()
    };
    let field = get(access_id(&bridge, input));
    let selection = field.text_selection().unwrap();
    assert_eq!(field.document_range().text(), value);
    assert_eq!(selection.text(), "123 cd");
    let boxes = selection.bounding_boxes();
    let [digits_box, tail_box] = boxes.as_slice() else {
        panic!("a selection separated by the Hebrew run needs two boxes, got {boxes:?}");
    };

    let [prefix, hebrew, digits, tail] = field.data().children() else {
        panic!("expected four runs in logical order");
    };
    assert_eq!(get(*digits).data().value(), Some("123"));
    assert_eq!(get(*tail).data().value(), Some(" cd"));
    let hebrew_box = get(*hebrew).bounding_box().unwrap();
    assert!(digits_box.x1 <= hebrew_box.x0 + 0.01);
    assert!(hebrew_box.x1 <= tail_box.x0 + 0.01);
    for id in [prefix, hebrew, digits, tail] {
        let run = get(*id);
        let data = run.data();
        let bounds = data.bounds().unwrap();
        let positions = data.character_positions().unwrap();
        let widths = data.character_widths().unwrap();
        assert!(bounds.x0 < bounds.x1 && bounds.y0 < bounds.y1);
        assert_eq!(positions.len(), data.character_lengths().len());
        assert_eq!(positions.len(), widths.len());
        assert!(positions.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(positions.iter().zip(widths).all(|(&x, &width)| {
            x >= 0.0 && width >= 0.0 && f64::from(x + width) <= bounds.width() + 0.01
        }));
    }
}

#[test]
fn accesskit_round_trips_both_affinities_at_a_soft_wrap_boundary() {
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
    use fret_core::text::{Affinity, TextEditConfig};
    use fret_core::{KeyCode, KeyStroke, Modifiers};

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let field = spawn_input(&mut tree, root, "aa aa aa aa");
    tree.set_text_input(
        field,
        Some(TextEditConfig::default().with(|c| c.multiline = true)),
    );
    tree.node_mut(field)
        .and_then(|mut node| node.edit_style(|s| s.width = Length::Px(40.0)))
        .unwrap();
    assert!(tree.set_focus_in(root, field));
    assert!(tree.set_text_selection_utf16(field, [1; 2]));
    let mut text = TextLayoutCache::new();
    assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut text, 1.0));
    assert!(
        tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::End, Modifiers::default()),
                repeat: false,
            },
            Default::default()
        )
        .consumed
    );
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut published = update(&mut bridge, &tree, root, &mut text);
    let boundary = tree.text_edit(field).unwrap().caret_utf16();
    let first_len = node(
        &published,
        node(&published, access_id(&bridge, field)).children()[0],
    )
    .character_lengths()
    .len();
    let position = |update: &TreeUpdate, field_id, affinity| {
        let runs = node(update, field_id).children();
        match affinity {
            Affinity::Upstream => TextPosition {
                node: runs[0],
                character_index: first_len,
            },
            Affinity::Downstream => TextPosition {
                node: runs[1],
                character_index: 0,
            },
        }
    };
    assert_eq!(
        node(&published, access_id(&bridge, field))
            .text_selection()
            .unwrap()
            .focus,
        position(&published, access_id(&bridge, field), Affinity::Upstream)
    );
    for affinity in [Affinity::Downstream, Affinity::Upstream] {
        let current = position(&published, access_id(&bridge, field), affinity);
        assert_eq!(
            bridge.action(
                &mut tree,
                request(
                    &bridge,
                    field,
                    Action::SetTextSelection,
                    Some(ActionData::SetTextSelection(TextSelection {
                        anchor: current,
                        focus: current,
                    }))
                )
            ),
            ActionResult::Handled
        );
        let edit = tree.text_edit(field).unwrap();
        assert_eq!(edit.caret_utf16(), boundary);
        assert_eq!(edit.visual_selection()[1].affinity, affinity);
        published = update(&mut bridge, &tree, root, &mut text);
        assert_eq!(
            node(&published, access_id(&bridge, field))
                .text_selection()
                .unwrap()
                .focus,
            position(&published, access_id(&bridge, field), affinity)
        );
    }
}

#[test]
fn disabled_read_only_text_does_not_offer_accessible_selection() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let editor = spawn_input(&mut tree, root, "selectable");
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let mut text = TextLayoutCache::new();
    for disabled in [false, true] {
        let mut flags = SemanticsFlags::READ_ONLY;
        flags.set(SemanticsFlags::DISABLED, disabled);
        tree.node_mut(editor)
            .and_then(|mut node| {
                node.set_semantics(Some(SemanticsNode::default().with(|node| {
                    node.flags = flags;
                })))
            })
            .unwrap();
        let delta = update(&mut bridge, &tree, root, &mut text);
        let projected = node(&delta, access_id(&bridge, editor));
        assert_eq!(projected.is_disabled(), disabled);
        assert_eq!(
            projected.supports_action(Action::SetTextSelection),
            !disabled
        );
        let selection = *projected.text_selection().unwrap();
        assert_eq!(
            bridge.action(
                &mut tree,
                request(
                    &bridge,
                    editor,
                    Action::SetTextSelection,
                    Some(ActionData::SetTextSelection(selection))
                )
            ),
            if disabled {
                ActionResult::Ignored
            } else {
                ActionResult::Handled
            }
        );
    }
}

#[test]
fn splits_visual_lines_into_grapheme_runs_and_round_trips_selection() {
    let value = format!("{} e\u{301} {} 👩‍🚀\r\n猫", "a".repeat(251), "x".repeat(10));
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, &value);
    let mut text = TextLayoutCache::new();
    let fonts = text.font_collection_mut();
    let families = fonts.register_fonts(Blob::new(Arc::new(ttf_noto_sans::REGULAR)), None);
    fonts.set_generic_families(
        GenericFamily::SansSerif,
        families.into_iter().map(|(id, _)| id),
    );
    tree.node_mut(input)
        .and_then(|mut node| node.set_bounds(Rect::new(10.0, 15.0, 16_000.0, 300.0)))
        .unwrap();
    tree.set_focus(Some(input));
    let end = value[..value.find('\r').unwrap()].encode_utf16().count();
    assert!(tree.set_text_selection_utf16(input, [252, end]));
    extract_draw_list(
        &tree,
        root,
        &mut text,
        &mut PaintCache::new(),
        1.0,
        &mut DrawList::new(),
    );

    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut text);
    let input_node = node(&initial, access_id(&bridge, input));
    let &[first, second, last] = input_node.children() else {
        panic!("expected three text runs")
    };
    let runs = [first, second, last].map(|id| node(&initial, id));
    assert!([first, second, last].iter().all(|id| id.0 >> 63 == 1));
    assert!(runs.iter().all(|node| node.role() == Role::TextRun));
    assert!(
        runs.iter()
            .all(|node| node.character_lengths().len() <= usize::from(u8::MAX))
    );
    assert_eq!(
        runs.iter()
            .map(|node| node.value().unwrap())
            .collect::<String>(),
        value
    );
    assert_eq!(runs[0].character_lengths().len(), usize::from(u8::MAX));
    assert_eq!(runs[0].character_lengths()[252], 3);
    assert_eq!(runs[0].word_starts(), &[0, 252, 254]);
    assert!(!runs[1].word_starts().contains(&0));
    assert_eq!(runs[1].character_lengths().last(), Some(&2));
    assert_eq!(runs[0].next_on_line(), Some(second));
    assert_eq!(runs[1].previous_on_line(), Some(first));
    assert_eq!(runs[1].next_on_line(), None);
    assert!(runs[2].bounds().unwrap().y0 > runs[0].bounds().unwrap().y0);
    let selection = *input_node.text_selection().unwrap();
    assert_eq!(
        selection.anchor,
        TextPosition {
            node: first,
            character_index: 252
        }
    );
    assert_eq!(
        selection.focus,
        TextPosition {
            node: second,
            character_index: 11
        }
    );

    let position = TextPosition {
        node: last,
        character_index: 1,
    };
    let reversed = TextSelection {
        anchor: position,
        focus: selection.anchor,
    };
    let previous = access_id(&bridge, input);
    let action = request(
        &bridge,
        input,
        Action::SetTextSelection,
        Some(ActionData::SetTextSelection(reversed)),
    );
    assert_eq!(bridge.action(&mut tree, action), ActionResult::Handled);
    assert_eq!(
        tree.selected_range_utf16(input),
        Some(fret_core::Utf16Range::new(
            252,
            value.encode_utf16().count()
        ))
    );
    assert_eq!(tree.text_edit(input).unwrap().caret_utf16(), 252);
    let delta = update(&mut bridge, &tree, root, &mut text);
    let updated = node(&delta, access_id(&bridge, input));
    let &[new_first, new_second, new_last] = updated.children() else {
        panic!("expected three republished text runs")
    };
    assert_ne!(access_id(&bridge, input), previous);
    assert_eq!(delta.nodes.len(), 2);
    assert!(
        delta
            .nodes
            .iter()
            .all(|(_, node)| node.role() != Role::TextRun)
    );
    assert_eq!(
        node(&delta, access_id(&bridge, root)).children()[0],
        access_id(&bridge, input)
    );
    assert_eq!(new_first, first);
    assert_eq!(new_second, second);
    assert_eq!(new_last, last);
    assert_eq!(
        updated.text_selection(),
        Some(&TextSelection {
            anchor: TextPosition {
                node: new_last,
                ..reversed.anchor
            },
            focus: TextPosition {
                node: new_first,
                ..reversed.focus
            },
        })
    );
}

#[test]
fn consumer_word_navigation_crosses_full_text_runs_in_both_directions() {
    const WORDS: usize = 102;
    const WORD: &str = "word ";
    // 512 graphemes also put the document end at index 256 with the old chunk size.
    let value = WORD.repeat(WORDS) + "go";
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, &value);
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let initial = update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
    let consumer = accesskit_consumer::Tree::new(initial, true);
    let input = consumer
        .state()
        .node_by_tree_local_id(access_id(&bridge, input), TreeId::ROOT)
        .unwrap();
    assert!(input.supports_text_ranges());

    let start = input.document_start();
    let end = input.document_end();
    let mut forward = start;
    for word in 1..=WORDS {
        forward = forward.forward_to_word_start();
        assert_eq!(forward.to_global_usv_index(), word * WORD.len());
    }
    assert_eq!(forward.forward_to_word_start(), end);
    assert_eq!(end.forward_to_word_start(), end);

    let mut backward = end;
    for word in (0..=WORDS).rev() {
        backward = backward.biased_to_end().backward_to_word_start();
        assert_eq!(backward.to_global_usv_index(), word * WORD.len());
    }
    assert_eq!(backward, start);
    assert_eq!(start.backward_to_word_start(), start);
}

#[test]
fn a_word_split_at_grapheme_255_has_no_extra_word_boundary() {
    let value = "word ".repeat(50) + "fourteen next";
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, &value);
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let update = update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
    let runs = node(&update, access_id(&bridge, input)).children();
    assert_eq!(node(&update, runs[0]).character_lengths().len(), 255);
    assert_eq!(node(&update, runs[1]).word_starts(), &[4]);
    let consumer = accesskit_consumer::Tree::new(update, true);
    let input = consumer
        .state()
        .node_by_tree_local_id(access_id(&bridge, input), TreeId::ROOT)
        .unwrap();
    let mut word = input.document_start();
    for _ in 0..50 {
        word = word.forward_to_word_start();
    }
    assert_eq!(word.to_global_usv_index(), 250);
    let next = word.forward_to_word_start();
    assert_eq!(next.to_global_usv_index(), 259);
    assert_eq!(next.backward_to_word_start(), word);
    let mut character = word;
    for i in 251..=257 {
        character = character.forward_to_character_start();
        assert_eq!(character.to_global_usv_index(), i);
    }
}

#[test]
fn inherited_secret_retracts_text_runs_and_author_metadata() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, "private value");
    tree.node_mut(input)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::default().with(|node| {
                node.label = Some("private label".into());
                node.description = Some("private description".into());
                node.test_id = Some("private id".into());
            })))
        })
        .unwrap();
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let first = update(&mut bridge, &tree, root, &mut text);
    assert!(
        !node(&first, access_id(&bridge, input))
            .children()
            .is_empty()
    );

    tree.node_mut(root)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::default().with(|node| {
                node.flags = SemanticsFlags::SECRET;
            })))
        })
        .unwrap();
    let redacted = update(&mut bridge, &tree, root, &mut text);
    let input_node = node(&redacted, access_id(&bridge, input));
    assert_eq!(input_node.role(), Role::PasswordInput);
    assert!(input_node.children().is_empty() && input_node.text_selection().is_none());
    assert_eq!(
        (
            input_node.label(),
            input_node.value(),
            input_node.description(),
            input_node.author_id()
        ),
        (None, None, None, None)
    );
    assert!(!input_node.supports_action(Action::SetValue));
    let action = request(
        &bridge,
        input,
        Action::SetValue,
        Some(ActionData::Value("replacement".into())),
    );
    assert_eq!(bridge.action(&mut tree, action), ActionResult::Ignored);
}

#[test]
fn dispatches_programmatic_actions_and_protects_ime_preedit() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let button = spawn_box(&mut tree);
    tree.append_child(root, button).unwrap();
    tree.set_click_action(button, Some(ActionId(9)));
    let input = spawn_input(&mut tree, root, "before");
    let binding = WriteBinding {
        path: PathId(5),
        commit: CommitPolicy::Blur,
    };
    tree.set_write_bindings(input, &[("value".into(), binding)]);
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let first = update(&mut bridge, &tree, root, &mut text);
    let ActionResult::Widget(widget_request) =
        bridge.action(&mut tree, request(&bridge, button, Action::Click, None))
    else {
        panic!("expected widget activation");
    };
    assert!(tree.pending_actions().is_empty());
    assert_eq!(widget_request.target(), button);
    assert_eq!(widget_request.action(), SemanticsActions::ACTIVATE);
    assert!(tree.activate_semantic(root, widget_request.target()));
    assert!(matches!(
        tree.drain_actions().collect::<Vec<_>>().as_slice(),
        [UiAction::Trigger {
            payload: None,
            source,
            action: ActionId(9),
            source_kind: ChangeSource::Programmatic,
            ..
        }] if *source == button
    ));
    assert_eq!(
        bridge.action(&mut tree, request(&bridge, input, Action::Focus, None)),
        ActionResult::Handled
    );
    assert_eq!(tree.focused(), Some(input));

    let preedit = |text: &str| InputEvent::ImePreedit {
        text: text.into(),
        selection_utf16: None,
    };
    let _ = tree.dispatch(root, preedit("編集中"), Default::default());
    let mark = tree.marked_range_utf16(input).unwrap();
    let set_value = |bridge: &Accessibility| {
        request(
            bridge,
            input,
            Action::SetValue,
            Some(ActionData::Value("after 🦀".into())),
        )
    };
    let selection = *node(&first, access_id(&bridge, input))
        .text_selection()
        .unwrap();
    for action in [
        set_value(&bridge),
        request(
            &bridge,
            input,
            Action::ReplaceSelectedText,
            Some(ActionData::Value("no".into())),
        ),
        request(
            &bridge,
            input,
            Action::SetTextSelection,
            Some(ActionData::SetTextSelection(selection)),
        ),
    ] {
        assert_eq!(bridge.action(&mut tree, action), ActionResult::Ignored);
    }
    assert_eq!(tree.marked_range_utf16(input), Some(mark));
    assert!(tree.pending_actions().is_empty());

    let _ = tree.dispatch(root, preedit(""), Default::default());
    assert_eq!(
        bridge.action(&mut tree, set_value(&bridge)),
        ActionResult::Ignored
    );
    update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        bridge.action(&mut tree, set_value(&bridge)),
        ActionResult::TextEdited(input)
    );
    let actions: Vec<_> = tree.drain_actions().collect();
    assert!(
        matches!(actions.as_slice(), [UiAction::SetPath { source, path, mode: EditMode::Absolute(value),
        phase: EditPhase::Commit, source_kind: ChangeSource::Programmatic, surface, channel: None, .. }]
        if *source == input && *path == binding.path && *surface == tree.surface_origin(root) && value.as_str() == Some("after 🦀"))
    );
    assert_eq!(
        bridge.action(
            &mut tree,
            request(
                &bridge,
                input,
                Action::SetTextSelection,
                Some(ActionData::SetTextSelection(selection))
            )
        ),
        ActionResult::Ignored
    );
}

#[test]
fn password_projection_keeps_public_validation_without_text_actions() {
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let input = spawn_input(&mut tree, root, "private value");
    let message = tree.spawn(
        NodeKind::Text("Use a longer password".into()),
        NodeStyle::default(),
    );
    tree.append_child(root, message).unwrap();
    tree.node_mut(input)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(SemanticsRole::TextInput).with(
            |node| {
                node.flags = SemanticsFlags::SECRET;
            },
        )))
        .unwrap();
    let mut feedback = fret_core::semantics::ControlSemantics::default()
        .with(|semantics| semantics.state = PseudoState::INVALID);
    feedback.properties_mut().required = Some(true);
    feedback.properties_mut().error_message = Some(message);
    tree.set_control_semantic_feedback(input, Some(feedback));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let projected = update(&mut bridge, &tree, root, &mut TextLayoutCache::new());
    let password = node(&projected, access_id(&bridge, input));
    assert_eq!(password.role(), Role::PasswordInput);
    assert!(password.is_required());
    assert_eq!(password.error_message(), Some(access_id(&bridge, message)));
    assert_eq!(password.invalid(), Some(accesskit::Invalid::True));
    assert_eq!(password.value(), None);
    assert!(!password.supports_action(Action::ReplaceSelectedText));
    assert!(!password.supports_action(Action::SetValue));
}
