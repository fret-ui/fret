#![cfg(feature = "editor-view")]
#![forbid(unsafe_code)]
mod common;
use common::*;
use fret_core::{InputEvent, KeyCode, KeyStroke, PointerId};
use fret_editor::*;
use fret_editor_ai::*;
fn click(s: &mut Surface, hit: OverlayHitRegion) {
    let r = hit.bounds();
    let point = [r.x + r.width * 0.5, r.y + r.height * 0.5];
    let result = s
        .view
        .pointer_down(point, 1, EditorModifiers::default(), 0, &mut s.cache);
    assert_eq!(result.overlay_action, Some(hit.action()));
    s.view.pointer_up();
}
#[test]
fn mount_submit_and_accept_on_one_surface() {
    let mut s = Surface::new(false);
    let draft = s.open(false);
    let _ = s.draw();
    s.dispatch(InputEvent::TextCommit("Guard zero length segments".into()));
    let (prompt, _) = s.prompt.as_ref().unwrap();
    let hit = *s
        .view
        .snapshot()
        .overlay_hits()
        .iter()
        .find(|h| prompt.resolve_hit(h) == Some(InlinePromptAction::Submit))
        .unwrap();
    click(&mut s, hit);
    let request = s.tree.text_edit(draft).unwrap().draft();
    assert_eq!(request, "Guard zero length segments");
    let old = "        let length = edge.length();";
    let new = "        let length = edge.length();\n        if length == 0.0 { continue; }";
    s.stream(1, old, new, true);
    let _ = s.draw();
    assert_eq!(s.view.document().unwrap().history().undo_depth(), 0);
    let (hit, id) = s
        .view
        .snapshot()
        .overlay_hits()
        .iter()
        .find_map(|h| match s.ghost.resolve_hit(h) {
            Some(GhostDiffAction::Accept(id)) => Some((*h, id)),
            _ => None,
        })
        .unwrap();
    click(&mut s, hit);
    s.ai.accept_hunk(&mut s.store.borrow_mut(), s.view.view_key(), id, 12)
        .unwrap();
    s.sync();
    assert!(s.view.rope().to_string().contains(new));
    assert_eq!(s.view.document().unwrap().history().undo_depth(), 1);
    assert!(s.ghost.resolve_hit(&hit).is_none());
    assert!(s.view.undo().unwrap());
    assert!(s.view.rope().to_string().starts_with(CODE));
}
#[test]
fn prompt_ime_survives_scroll_and_escape_returns_focus() {
    let mut s = Surface::new(true);
    let draft = s.open(true);
    let _ = s.draw();
    s.dispatch(InputEvent::TextCommit("Keep this".into()));
    s.dispatch(InputEvent::ImePreedit {
        text: "输入".into(),
        selection_utf16: None,
    });
    let before = s.tree.ime_query(s.root, &mut s.cache).unwrap();
    assert!(before.marked_range_utf16().is_some());
    let epoch = s.tree.text_ime_epoch(draft).unwrap();
    let point = [before.cursor_area().x, before.cursor_area().y];
    let y = s.view.scroll_offset().1;
    let wheel = InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0., 16.],
        modifiers: Default::default(),
    };
    let response = s.dispatch(wheel);
    assert!(!response.consumed);
    assert_eq!(s.view.scroll_offset().1, y + 16.);
    s.sync();
    let after = s.tree.ime_query(s.root, &mut s.cache).unwrap();
    assert_eq!(before.cursor_area().y - 16., after.cursor_area().y);
    assert_eq!(after.marked_range_utf16(), before.marked_range_utf16());
    assert_eq!(s.tree.text_ime_epoch(draft), Some(epoch));
    let escape = KeyStroke::logical(KeyCode::Escape, Default::default());
    let down = InputEvent::KeyDown {
        stroke: escape.clone(),
        repeat: false,
    };
    let response = s.dispatch(down.clone());
    assert!(response.ime_owned || response.consumed);
    assert!(s.tree.marked_range_utf16(draft).is_none());
    assert_eq!(s.tree.focused(), Some(draft));
    assert_eq!(s.tree.text_edit(draft).unwrap().draft(), "Keep this");
    s.dispatch(InputEvent::KeyUp { stroke: escape });
    let handle = s.prompt.as_ref().unwrap().0.handle();
    let response = s.dispatch(down);
    assert!(!response.ime_owned);
    assert!(s.prompt.is_none());
    assert!(handle.content_rect(s.view.snapshot()).is_none());
    assert_eq!(s.tree.focused(), Some(s.node));
    assert!(s.tree.occupant_id(draft).is_none());
    assert!(s.tree.ime_query(s.root, &mut s.cache).is_none());
    assert!(s.view.snapshot().bands().is_empty());
    assert_eq!(s.view.document().unwrap().history().undo_depth(), 0);
    assert!(s.view.rope().to_string().starts_with(CODE));
}

#[test]
fn sticky_clipping_header_invalidation_resize_and_drop() {
    let mut s = Surface::new(false);
    let draft = s.open(false);
    let (prompt, mount) = s.prompt.as_mut().unwrap();
    let handle = prompt.handle();
    let before = handle.content_rect(s.view.snapshot()).unwrap();
    let old_hit = *s
        .view
        .snapshot()
        .overlay_hits()
        .iter()
        .find(|h| prompt.resolve_hit(h).is_some())
        .unwrap();
    assert_eq!(
        prompt.set_band_height(f32::NAN, &mut s.view),
        Err(AiError::BandRejected)
    );
    prompt.set_band_height(150., &mut s.view).unwrap();
    let mut header = InlinePromptHeader::default();
    header.title = "Generating edits".into();
    header.streaming = true;
    prompt.update_header(header);
    assert!(prompt.resolve_hit(&old_hit).is_none());
    let root = mount.root();
    s.sync();
    let f = s.view.snapshot();
    let after = handle.content_rect(f).unwrap();
    assert!(after.height > before.height);
    let (prompt, _) = s.prompt.as_ref().unwrap();
    assert_eq!(
        f.overlay_hits()
            .iter()
            .filter_map(|h| prompt.resolve_hit(h))
            .collect::<Vec<_>>(),
        vec![InlinePromptAction::Cancel]
    );
    let top = f.interactive_code_rect().y;
    s.view.scroll_by(0., f64::from(after.y - top + 8.));
    s.sync();
    let f = s.view.snapshot();
    let clipped = handle.content_rect(f).unwrap();
    assert!(f.top_occlusion_px() > 0.);
    assert_eq!(clipped.y, f.interactive_code_rect().y);
    assert!(clipped.height < after.height);
    assert_eq!(s.tree.bounds(root), Some(clipped));
    assert!(s.tree.occupant_id(draft).is_some());
    let (prompt, mount) = s.prompt.take().unwrap();
    drop(prompt);
    assert!(handle.content_rect(s.view.snapshot()).is_none());
    s.base
        .unmount_bundle(&mut s.tree, &mut s.data, mount)
        .unwrap();
    s.sync();
    assert!(s.view.snapshot().bands().is_empty());
}

#[test]
fn hidden_prompt_keeps_draft_through_scroll_fold_and_anchor_deletion() {
    let mut s = Surface::new(false);
    let draft = s.open(false);
    s.dispatch(InputEvent::TextCommit("preserve".into()));
    let (prompt, mount) = s.prompt.as_ref().unwrap();
    let handle = prompt.handle();
    let root = mount.root();
    let hidden = |s: &Surface| {
        assert!(handle.content_rect(s.view.snapshot()).is_none());
        assert_eq!(
            s.tree.effective_layout_display(root).unwrap(),
            fret_core::layout::Display::None
        );
        assert!(!s.tree.eligibility(draft).is_focus_eligible());
        assert_eq!(s.tree.focused(), Some(s.node));
        assert!(s.view.is_focused());
        assert_eq!(s.tree.text_edit(draft).unwrap().draft(), "preserve");
        assert!(
            s.view.snapshot().overlay_hits().iter().all(|hit| s
                .prompt
                .as_ref()
                .unwrap()
                .0
                .resolve_hit(hit)
                .is_none())
        );
    };
    let visible = |s: &Surface| {
        assert!(handle.content_rect(s.view.snapshot()).is_some());
        assert_eq!(s.tree.focused(), Some(draft));
        assert_eq!(s.tree.text_edit(draft).unwrap().draft(), "preserve");
        assert!(!s.view.is_focused());
    };
    s.view.set_scroll(0., 600.);
    s.sync();
    hidden(&s);
    s.view.set_scroll(0., 48.);
    s.sync();
    visible(&s);
    let fold = FoldRange::new(4, 13);
    s.view.toggle_fold_range(fold);
    s.sync();
    hidden(&s);
    s.view.toggle_fold_range(fold);
    s.sync();
    visible(&s);
    let r = s.view.rope().line_range(6).unwrap();
    let changes = ChangeSet::from_edits(
        s.view.rope().len_bytes(),
        [TextEdit::delete(r.start, r.end)],
    )
    .unwrap();
    s.store
        .borrow_mut()
        .dispatch_transaction(
            s.view.document_key(),
            Some(s.view.view_key()),
            Transaction::new(changes, EditOrigin::UserInput, 3),
        )
        .unwrap();
    s.sync();
    assert!(s.prompt.is_none());
    assert!(handle.content_rect(s.view.snapshot()).is_none());
    assert!(s.tree.occupant_id(draft).is_none());
    assert!(s.tree.occupant_id(root).is_none());
    assert_eq!(s.tree.focused(), Some(s.node));
    assert!(s.view.is_focused());
    assert!(s.view.snapshot().bands().is_empty());
    s.dispatch(InputEvent::TextCommit("parent".into()));
    assert!(s.prompt.is_none());
    assert!(s.view.rope().to_string().contains("parent"));
}
#[test]
fn prompt_forwards_residual_axes_shift_and_trackpad_phases() {
    use fret_core::{Modifiers, ScrollPhase::*};
    let mut s = Surface::new(false);
    let draft = s.open(false);
    let owner = s.view.fresh_band_owner();
    assert!(s.view.set_owner_min_content_width(owner, 1800.));
    s.dispatch(InputEvent::TextCommit("a\n".repeat(18).into()));
    // Exercise a scrollable prompt with the last six pixels left to travel.
    let port = s.tree.parent(draft).unwrap();
    s.sync();
    let max = s.tree.scroll_limit(port)[1];
    assert!(max > 10.);
    assert!(s.tree.set_scroll_offset(port, [0., max - 6.]));
    let point = |s: &Surface| {
        let r = s.tree.bounds(port).unwrap();
        [r.x + 18., r.y + 18.]
    };
    let before = s.view.scroll_offset();
    let response = s.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: point(&s),
        delta: [12., 20.],
        modifiers: Default::default(),
    });
    assert!(response.consumed);
    assert_eq!(response.controller_delta(), Some([12., 14.]));
    assert_eq!(s.view.scroll_offset(), (before.0 + 12., before.1 + 14.));
    let modifiers = Modifiers {
        shift: true,
        ..Default::default()
    };
    s.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: point(&s),
        delta: [0., 10.],
        modifiers,
    });
    assert_eq!(s.view.scroll_offset(), (before.0 + 22., before.1 + 14.));
    assert!(s.tree.set_scroll_offset(port, [0., max - 6.]));
    let before = s.view.scroll_offset();
    let response = s.dispatch(InputEvent::TrackpadScroll {
        id: PointerId::Mouse,
        point: point(&s),
        delta: [0., 20.],
        phase: Started,
        modifiers: Default::default(),
    });
    assert_eq!(response.controller_delta(), Some([0., 14.]));
    assert_eq!(s.view.scroll_offset(), (before.0, before.1 + 14.));
    // Start a fresh physical sequence over an unmodified, non-scrolling draft.
    let mut s = Surface::new(false);
    let draft = s.open(false);
    let r = s.tree.bounds(draft).unwrap();
    let point = [r.x + 10., r.y + 10.];
    for (phase, delta, expected) in [
        (Started, 4., 4.),
        (Moved, 8., 8.),
        (Ended, 0., 0.),
        (Started, 3., 3.),
        (Cancelled, 12., 0.),
    ] {
        let before = s.view.scroll_offset();
        s.dispatch(InputEvent::TrackpadScroll {
            id: PointerId::Mouse,
            point,
            delta: [0., delta],
            phase,
            modifiers: Default::default(),
        });
        assert_eq!(
            s.view.scroll_offset(),
            (before.0, before.1 + expected),
            "{phase:?}"
        );
    }
}
#[test]
fn real_parent_target_resumes_after_ime_and_histories_are_independent() {
    use fret_core::text::{TextInputProjection, TextInputTarget};
    let mut s = Surface::new(false);
    assert!(s.view.is_focused());
    let TextInputProjection::Public(before) = s.view.input_projection() else {
        panic!()
    };
    assert!(before.text().starts_with(CODE));
    s.dispatch(InputEvent::TextCommit("// parent\n".into()));
    assert_eq!(s.view.document().unwrap().history().undo_depth(), 1);
    let draft = s.open(false);
    assert!(!s.view.is_focused());
    s.dispatch(InputEvent::TextCommit("draft".into()));
    let undo = KeyStroke::logical(
        KeyCode::Character("z".into()),
        s.tree.shortcut_platform().primary_modifiers(),
    );
    s.dispatch(InputEvent::KeyDown {
        stroke: undo.clone(),
        repeat: false,
    });
    s.dispatch(InputEvent::KeyUp { stroke: undo });
    assert_eq!(s.tree.text_edit(draft).unwrap().draft(), "");
    assert!(s.view.rope().to_string().starts_with("// parent\n"));
    s.dispatch(InputEvent::ImePreedit {
        text: "输入".into(),
        selection_utf16: None,
    });
    let r = s.tree.bounds(draft).unwrap();
    let y = s.view.scroll_offset().1;
    s.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [r.x + 5., r.y + 5.],
        delta: [0., 8.],
        modifiers: Default::default(),
    });
    assert_eq!(s.view.scroll_offset().1, y + 8.);
    assert!(s.tree.marked_range_utf16(draft).is_some());
    let esc = KeyStroke::logical(KeyCode::Escape, Default::default());
    for open in [true, false] {
        s.dispatch(InputEvent::KeyDown {
            stroke: esc.clone(),
            repeat: false,
        });
        s.dispatch(InputEvent::KeyUp {
            stroke: esc.clone(),
        });
        assert_eq!(s.prompt.is_some(), open);
        assert_eq!(s.view.is_focused(), !open);
    }
    assert!(s.view.undo().unwrap());
    assert!(s.view.rope().to_string().starts_with(CODE));
    s.sync();
    s.dispatch(InputEvent::TextCommit("// resumed\n".into()));
    let TextInputProjection::Public(after) = s.view.input_projection() else {
        panic!()
    };
    assert!(after.text().starts_with("// resumed\n"));
    assert_eq!(s.view.document().unwrap().history().undo_depth(), 1);
}

#[test]
fn parent_input_while_hidden_revokes_draft_focus_restoration() {
    for composing in [false, true] {
        let mut s = Surface::new(false);
        let draft = s.open(false);
        s.dispatch(InputEvent::TextCommit("draft".into()));
        s.view.set_scroll(0., 600.);
        s.sync();
        assert_eq!(s.tree.focused(), Some(s.node));
        s.dispatch(if composing {
            InputEvent::ImePreedit {
                text: "入力".into(),
                selection_utf16: None,
            }
        } else {
            InputEvent::TextCommit("parent".into())
        });
        s.view.set_scroll(0., 48.);
        s.sync();
        assert!(
            s.prompt
                .as_ref()
                .unwrap()
                .0
                .handle()
                .content_rect(s.view.snapshot())
                .is_some()
        );
        assert_eq!(s.tree.focused(), Some(s.node));
        assert!(s.view.is_focused());
        assert_eq!(s.tree.text_edit(draft).unwrap().draft(), "draft");
        if composing {
            assert_eq!(s.view.active_preedit().unwrap().text, "入力");
        } else {
            assert!(s.view.rope().to_string().contains("parent"));
        }
    }
}

#[test]
fn eof_appends_preserve_the_same_prompt_and_draft_across_sync_boundaries() {
    for (source, suffix, delete_to, survives) in [
        ("a\nbc", "!", 4, true),
        ("a\nbc", "!\nnext", 4, true),
        ("a\nbc", "\nnext", 4, true),
        ("a\nbc", "\nnext", 5, false),
        ("a\nbc", "!\nnext", 6, false),
        ("a\nbc\n", "next", 5, false),
        ("a\nbc\n", "next", 4, true),
        ("a\nbc\r\n", "next", 6, false),
    ] {
        for batched in [false, true] {
            let mut s = Surface::new(false);
            let edit = |s: &Surface, change| {
                let doc = s.view.document_key();
                let len = s.store.borrow().document(doc).unwrap().rope().len_bytes();
                let changes = ChangeSet::from_edits(len, [change]).unwrap();
                s.store
                    .borrow_mut()
                    .dispatch_transaction(
                        doc,
                        Some(s.view.view_key()),
                        Transaction::new(changes, EditOrigin::UserInput, 0),
                    )
                    .unwrap();
            };
            edit(&s, TextEdit::replace(0, s.view.rope().len_bytes(), source));
            s.sync();
            let draft = s.open_at(1, false);
            s.dispatch(InputEvent::TextCommit("preserve this draft".into()));
            edit(&s, TextEdit::insert(source.len(), suffix));
            if !batched {
                s.sync();
            }
            edit(&s, TextEdit::delete(2, delete_to));
            s.sync();
            assert_eq!(
                s.prompt.is_some(),
                survives,
                "{source:?} {suffix:?} {delete_to} {batched}"
            );
            if survives {
                assert_eq!(
                    s.tree.text_edit(draft).unwrap().draft(),
                    "preserve this draft"
                );
                assert_eq!(
                    s.view.snapshot().bands()[0].band().placement(),
                    BlockPlacement::AfterLine(1)
                );
            } else {
                assert!(s.tree.occupant_id(draft).is_none());
                assert!(s.view.snapshot().bands().is_empty());
            }
        }
    }
}
