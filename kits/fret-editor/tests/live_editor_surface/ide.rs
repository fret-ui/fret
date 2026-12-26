use super::*;
use fret_editor::{
    CompletionItem, CompletionKind, CompletionSession, EditorStatusCommand, HoverCard, IdeKey,
    InlayHint, InlayHintKind, InlayVisual, LineEnding, QuickFix, SignatureHelp,
};

fn surface(text: &str) -> EditorViewportSurface {
    EditorViewportSurface::new(
        text,
        EditorSurfaceConfig::default().with(|c| {
            c.show_minimap = false;
            c.word_wrap = false;
        }),
        EditorSurfaceTheme::dark(),
    )
}
fn hint(anchor: usize) -> InlayHint {
    InlayHint::new(
        anchor,
        InlayHintKind::Parameter,
        InlayVisual::new("arg:", Color::from_srgb8(57, 73, 99, 255), Color::WHITE),
    )
    .with_payload(43)
}
fn key(s: &mut EditorViewportSurface, k: IdeKey) -> bool {
    s.handle_ide_key(k, 4, 100).unwrap()
}
#[test]
fn completion_prefix_typing_and_isolated_undo() {
    let mut s = surface("");
    s.start_completion(CompletionSession::new(
        vec![CompletionItem::new("print", CompletionKind::Function)],
        "",
    ));
    s.insert_text("p", BeforeInputKind::InsertText, 99).unwrap();
    assert_eq!(s.completion().unwrap().query(), "p");
    assert!(key(&mut s, IdeKey::Enter));
    assert_eq!(s.rope(), "print");
    assert_eq!(s.selection().primary().head, 5);
    assert!(s.undo().unwrap());
    assert_eq!(s.rope(), "p");
    assert!(s.undo().unwrap());
    assert_eq!(s.rope(), "");
}
#[test]
fn snippet_stops_remap_across_multi_cursor_edits_and_undo() {
    let mut s = surface("x x");
    s.move_horizontal(true, true);
    s.select_next_occurrence();
    assert_eq!(s.selection().len(), 2);
    s.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("fn", "${2:tail}(${1:x}, $1)$0")],
        "",
    ));
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.rope(), "tail(x, x) tail(x, x)");
    assert_eq!(s.selection().len(), 4);
    assert_eq!(s.status_snapshot().selected_chars, 4);
    s.insert_text("数据", BeforeInputKind::InsertText, 101)
        .unwrap();
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.status_snapshot().selected_chars, 8);
    s.insert_text("f", BeforeInputKind::InsertText, 102)
        .unwrap();
    assert!(key(&mut s, IdeKey::Tab));
    assert!(!s.snippet_active());
    assert_eq!(s.rope(), "f(数据, 数据) f(数据, 数据)");
    assert_eq!(s.selection().ranges()[0].head, "f(数据, 数据)".len());
    assert_eq!(s.selection().ranges()[1].head, s.rope().len_bytes());
    assert_eq!(s.document().history().undo_depth(), 3);
    for _ in 0..3 {
        assert!(s.undo().unwrap());
    }
    assert_eq!(s.rope(), "x x");
    assert_eq!(s.selection().len(), 2);
    assert!(s.redo().unwrap());
    assert_eq!(s.selection().len(), 4);
}
#[test]
fn inlay_geometry_and_click_snap_to_real_byte() {
    let mut s = surface("a中b");
    let mut cache = bundled_text_cache();
    let mut out = DrawList::new();
    let bounds = Rect::new(0., 0., 480., 128.);
    let h = hint(1);
    let fill = h.visual.fill;
    s.set_inlay_hints(vec![h]);
    s.prewarm(bounds, &mut cache, &mut out);
    let before = s
        .byte_rect(1, EditorAffinity::Upstream, &mut cache)
        .unwrap();
    let after = s
        .byte_rect(1, EditorAffinity::Downstream, &mut cache)
        .unwrap();
    assert!(after.x - before.x > 20., "{before:?} {after:?}");
    let pill = out
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::SdfQuad {
                bounds, fill: f, ..
            } if *f == fill => Some(*bounds),
            _ => None,
        })
        .unwrap();
    let pos = [pill.x + pill.width * 0.65, pill.y + pill.height * 0.5];
    assert!(matches!(
        s.hit_test(pos, &mut cache),
        EditorSurfaceHit::Text { byte: 1, .. }
    ));
    assert_eq!(s.inlay_hit(pos, &mut cache).unwrap().payload, Some(43));
    assert!(s.hovered_token_rect(pos, &mut cache).is_none());
    s.pointer_down(pos, 1, EditorModifiers::default(), 0, &mut cache);
    s.pointer_up();
    assert_eq!(s.selection().primary().head, 1);
    s.move_horizontal(true, false);
    assert_eq!(s.selection().primary().head, 4);
    s.move_horizontal(false, false);
    assert_eq!(s.selection().primary().head, 1);
    assert_eq!(s.project_windowed_ime(&mut cache).window_text(), "a中b");
    s.insert_text("!", BeforeInputKind::InsertText, 1).unwrap();
    assert_eq!(s.inlay_hints()[0].anchor, 2);
}
#[test]
fn ghost_paint_accept_word_and_dismiss() {
    let mut s = surface("x\ny");
    let mut cache = bundled_text_cache();
    let mut out = DrawList::new();
    let bounds = Rect::new(0., 0., 480., 240.);
    let initial = s.primary_caret_rect(&mut cache).unwrap();
    s.set_ghost_text("first second\n    third");
    s.prewarm(bounds, &mut cache, &mut out);
    assert_eq!(s.primary_caret_rect(&mut cache).unwrap(), initial);
    assert!(
        s.byte_rect(1, EditorAffinity::Downstream, &mut cache)
            .unwrap()
            .y
            > initial.y
    );
    assert!(
        out.commands()
            .iter()
            .any(|cmd| matches!(cmd,DrawCmd::GlyphRun{color,..} if *color==s.theme().ghost_text))
    );
    assert_eq!(s.project_windowed_ime(&mut cache).window_text(), "x\ny");
    assert!(key(&mut s, IdeKey::CtrlRight));
    assert_eq!(s.rope(), "firstx\ny");
    assert_eq!(s.ghost_text(), Some(" second\n    third"));
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.rope(), "first second\n    thirdx\ny");
    assert!(s.undo().unwrap());
    assert_eq!(s.rope(), "firstx\ny");
    s.set_ghost_text("abc");
    s.insert_text("a", BeforeInputKind::InsertText, 100)
        .unwrap();
    assert_eq!(s.ghost_text(), Some("bc"));
    s.insert_text("!", BeforeInputKind::InsertText, 101)
        .unwrap();
    assert!(s.ghost_text().is_none());
    s.set_ghost_text("abc");
    assert!(key(&mut s, IdeKey::Escape));
    assert!(s.ghost_text().is_none());
}

#[test]
fn ime_owns_keys_and_projection_while_portals_are_open() {
    let mut s = surface("token");
    let mut cache = bundled_text_cache();
    let mut out = DrawList::new();
    let bounds = Rect::new(0., 0., 480., 150.);
    s.prewarm(bounds, &mut cache, &mut out);
    let first = s.primary_caret_rect(&mut cache).unwrap();
    let hover = HoverCard::default();
    let snap = s
        .hover_snapshot([first.x + 3., first.y + 4.], &hover, &mut cache)
        .unwrap();
    assert_eq!(snap.token(), Some(0..5));
    s.set_inlay_hints(vec![hint(0)]);
    s.set_ghost_text("ghost");
    s.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("print", "print($1)$0")],
        "",
    ));
    s.ime_set_preedit(Some(ActivePreedit::new(0, "拼", 3..3)));
    out.clear();
    s.paint(bounds, 1., &mut cache, &mut out);
    assert!(
        !out.commands()
            .iter()
            .any(|cmd| matches!(cmd,DrawCmd::GlyphRun{color,..} if *color==s.theme().ghost_text))
    );
    assert!(s.ghost_text().is_none());
    let caret = s.primary_caret_rect(&mut cache).unwrap();
    assert!(caret.x > first.x + 20.);
    assert_eq!(s.completion_snapshot(&mut cache).unwrap().anchor(), caret);
    assert_eq!(
        s.quick_fix_snapshot(&[QuickFix::default()], &mut cache)
            .unwrap()
            .anchor(),
        caret
    );
    assert_eq!(
        s.signature_snapshot(&SignatureHelp::default(), &mut cache)
            .unwrap()
            .anchor(),
        caret
    );
    for k in [
        IdeKey::Tab,
        IdeKey::Enter,
        IdeKey::Escape,
        IdeKey::Down,
        IdeKey::CtrlRight,
    ] {
        assert!(!key(&mut s, k));
    }
    assert!(s.active_preedit().is_some());
    assert_eq!(s.rope(), "token");
    s.ime_set_preedit(None);
    assert_eq!(s.ghost_text(), Some("ghost"));
    assert!(key(&mut s, IdeKey::Escape));
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.rope(), "ghosttoken");
}
#[test]
fn status_coordinates_diagnostics_and_eol_history() {
    let mut cache = bundled_text_cache();
    let mut s = surface("文\nx\r\ny");
    s.set_diagnostics(
        Default::default(),
        vec![
            OverviewMarker::new(2, DiagnosticSeverity::Error),
            OverviewMarker::new(1, DiagnosticSeverity::Warning),
        ],
    );
    let st = s.status_snapshot();
    assert_eq!(
        (st.error_count, st.warning_count, st.is_dirty),
        (1, 1, false)
    );
    let mut command =
        |s: &mut EditorViewportSurface, c| assert!(s.status_command(c, 1, &mut cache).unwrap());
    command(&mut s, EditorStatusCommand::JumpNextDiagnostic);
    assert_eq!(s.status_snapshot().line, 2);
    command(&mut s, EditorStatusCommand::JumpPrevDiagnostic);
    assert_eq!(s.status_snapshot().line, 3);
    command(&mut s, EditorStatusCommand::SetEol(LineEnding::CrLf));
    assert_eq!(s.rope(), "文\r\nx\r\ny");
    assert_eq!(s.status_snapshot().line, 3);
    assert!(s.status_snapshot().is_dirty);
    assert!(s.undo().unwrap());
    assert!(!s.status_snapshot().is_dirty);
    assert_eq!(s.status_snapshot().eol, LineEnding::Lf);
    command(&mut s, EditorStatusCommand::GotoLine(1));
    s.move_horizontal(true, true);
    assert_eq!(
        (
            s.status_snapshot().column,
            s.status_snapshot().selected_chars
        ),
        (2, 1)
    );
    command(
        &mut s,
        EditorStatusCommand::SetLanguage(BuiltInLanguage::Rust),
    );
    assert_eq!(s.status_snapshot().language_id, "rust");
    let mut single = surface("abc");
    command(&mut single, EditorStatusCommand::SetEol(LineEnding::CrLf));
    single.smart_newline("  ", 1).unwrap();
    assert_eq!(single.rope(), "\r\nabc");
}
#[test]
fn warmed_inline_scroll_motion_blink_and_status_allocate_zero_bytes() {
    let mut s =
        surface(&"let argument = value; // code for horizontal scrolling\n".repeat(100_000));
    let mut cache = bundled_text_cache();
    let mut out = DrawList::new();
    let bounds = Rect::new(0., 0., 290., 145.);
    s.set_inlay_hints(vec![hint(4), hint(15)]);
    s.set_ghost_text("preview\nnext");
    s.prewarm(bounds, &mut cache, &mut out);
    let mut run = |phase| {
        for i in 0..24 {
            match phase {
                0 => s.set_scroll((i % 4) as f64 * 8., (i % 3) as f64 * 4.),
                1 => s.move_horizontal(i < 12, false),
                2 => {
                    s.tick_blink(i * 530_000_000);
                }
                3 => {
                    s.move_vertical(if i % 2 == 0 { 1 } else { -1 }, false, &mut cache);
                    assert_eq!(s.status_snapshot().line, if i % 2 == 0 { 2 } else { 1 });
                }
                _ => {
                    std::hint::black_box(s.status_snapshot());
                    continue;
                }
            }
            assert!(s.ghost_text().is_some());
            out.clear();
            s.paint(bounds, 1., &mut cache, &mut out);
            assert!(out.commands().iter().any(
                |cmd| matches!(cmd,DrawCmd::GlyphRun{color,..} if *color==s.theme().ghost_text)
            ));
        }
    };
    for phase in 0..5 {
        run(phase);
    }
    for (phase, name) in ["scroll", "caret", "blink", "cross-line", "status"]
        .into_iter()
        .enumerate()
    {
        let stats = allocation_counter::measure(|| run(phase));
        eprintln!(
            "{name}: {} B, {} allocations",
            stats.bytes_total, stats.count_total
        );
        assert_eq!((stats.bytes_total, stats.count_total), (0, 0), "{name}");
    }
}

#[test]
fn ghost_rows_skip_on_vertical_motion_and_snap_on_click() {
    let mut s = surface("a\nb");
    let mut cache = bundled_text_cache();
    let mut out = DrawList::new();
    let bounds = Rect::new(0., 0., 320., 220.);
    s.set_ghost_text("first\nsecond\nthird");
    s.prewarm(bounds, &mut cache, &mut out);
    let caret = s.primary_caret_rect(&mut cache).unwrap();
    let hit = s.hit_test([caret.x + 12., caret.y + 1.5 * caret.height], &mut cache);
    assert!(
        matches!(hit, EditorSurfaceHit::Text { byte: 0, .. }),
        "{hit:?}"
    );
    s.move_vertical(1, false, &mut cache);
    assert_eq!(s.status_snapshot().line, 2);
}
#[test]
fn conversion_preserves_empty_line_boundaries_and_saved_state() {
    let mut s = surface("a\n\nb");
    let mut cache = bundled_text_cache();
    s.status_command(EditorStatusCommand::GotoLine(2), 0, &mut cache)
        .unwrap();
    s.status_command(EditorStatusCommand::SetEol(LineEnding::CrLf), 1, &mut cache)
        .unwrap();
    assert_eq!(s.selection().primary().head, 3);
    assert_eq!(s.rope(), "a\r\n\r\nb");
    s.mark_saved();
    assert!(!s.status_snapshot().is_dirty);
    s.undo().unwrap();
    assert!(s.status_snapshot().is_dirty);
    s.redo().unwrap();
    assert!(!s.status_snapshot().is_dirty);
}
#[test]
fn provider_commit_respects_policy_and_real_replacement_span() {
    let mut s = surface("p");
    s.move_horizontal(true, false);
    s.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("print", "print($1)$0")],
        "p",
    ));
    s.set_before_input_hook(|event| {
        assert_eq!(event.replaced_scalars(), 1);
        BeforeInputDecision::Reject
    });
    assert!(!key(&mut s, IdeKey::Tab));
    assert_eq!(s.rope(), "p");
    s.clear_before_input_hook();
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.selection().primary().head, 6);
    s.ime_set_preedit(Some(ActivePreedit::new(6, "漢", 3..3)));
    assert!(!key(&mut s, IdeKey::Tab));
    assert!(s.ime_commit("漢", 2).unwrap());
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.selection().primary().head, "print(漢)".len());
    assert!(s.undo().unwrap());
    assert_eq!(s.rope(), "print()");
}

#[test]
fn updating_earlier_pills_preserves_unaffected_wrapped_hits() {
    let mut s = surface("header\nlet some_long_name = value;");
    s.set_config(s.config().clone().with(|c| {
        c.word_wrap = true;
        c.text_scale = 1.5;
    }));
    let mut cache = bundled_text_cache();
    let mut out = DrawList::new();
    let bounds = Rect::new(0., 0., 257., 300.);
    let mut h = hint(28);
    h.kind = InlayHintKind::Type;
    s.set_inlay_hints(vec![h.clone()]);
    s.prewarm(bounds, &mut cache, &mut out);
    let pill = out
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. } if *fill == h.visual.fill => Some(*bounds),
            _ => None,
        })
        .unwrap();
    let pos = [pill.x + pill.width * 0.5, pill.y + pill.height * 0.5];
    let hit = s.hit_test(pos, &mut cache);
    assert!(
        matches!(
            hit,
            EditorSurfaceHit::Text {
                byte: 28,
                visual_line: 1..,
                ..
            }
        ),
        "{hit:?}"
    );
    s.set_inlay_hints(vec![hint(0).with_payload(77), h]);
    out.clear();
    s.paint(bounds, 1., &mut cache, &mut out);
    assert_eq!(s.hit_test(pos, &mut cache), hit);
    assert_eq!(s.inlay_hit(pos, &mut cache).unwrap().payload, Some(43));
    s.set_inlay_hints(Vec::new());
    out.clear();
    s.paint(bounds, 1., &mut cache, &mut out);
    assert!(s.inlay_hit(pos, &mut cache).is_none());
}

fn commit_template(s: &mut EditorViewportSurface, template: &str) {
    s.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("test", template)],
        "",
    ));
    assert!(key(s, IdeKey::Tab));
}
fn select(s: &mut EditorViewportSurface, ranges: &[SelectionRange]) {
    s.apply_change_set(
        &fret_editor::ChangeSet::empty(s.rope().len_bytes()),
        SelectionSet::from_ranges(ranges.iter().copied(), 0, s.rope()),
        0,
        fret_editor::HistoryGroupKind::Isolated,
    )
    .unwrap();
}

#[test]
fn ghost_trailing_edge_hits_first_half_of_following_source() {
    for (ghost, source) in [("preview", "W"), ("one\ntwo", "W"), ("测试\n示例", "中")] {
        let mut s = surface(source);
        let mut cache = bundled_text_cache();
        let mut out = DrawList::new();
        let bounds = Rect::new(0., 0., 500., 160.);
        let start = s.primary_caret_rect(&mut cache).unwrap();
        let w = s
            .byte_rect(source.len(), EditorAffinity::Upstream, &mut cache)
            .unwrap()
            .x
            - start.x;
        assert!(w > 0.);
        s.set_ghost_text(ghost);
        s.prewarm(bounds, &mut cache, &mut out);
        assert_eq!(s.primary_caret_rect(&mut cache).unwrap(), start);
        let end = s
            .byte_rect(source.len(), EditorAffinity::Upstream, &mut cache)
            .unwrap();
        let pos = [end.x - w * 0.75, end.y + end.height * 0.5];
        let EditorSurfaceHit::Text {
            byte,
            affinity: _,
            doc_line,
            visual_line,
            inside_text,
        } = s.hit_test(pos, &mut cache)
        else {
            panic!("missing source")
        };
        assert_eq!(
            (byte, doc_line, visual_line, inside_text),
            (0, 0, usize::from(ghost.contains('\n')), true),
            "{ghost}"
        );
        assert!(
            s.hovered_token_rect([start.x + 3., start.y + start.height * 0.5], &mut cache)
                .is_none()
        );
        s.pointer_down(pos, 1, EditorModifiers::default(), 0, &mut cache);
        s.pointer_up();
        s.insert_text("!", BeforeInputKind::InsertText, 1).unwrap();
        assert_eq!(s.rope(), &format!("!{source}"));
    }
}

#[test]
fn eol_checks_replacement_budget_and_hook_atomically() {
    let mut cache = bundled_text_cache();
    for mode in [0, 1, 2, 3] {
        let mut s = surface("a\n\nb");
        if mode < 2 {
            s.set_before_input_policy(BeforeInputPolicy::max_scalars(
                5,
                if mode == 0 {
                    FilterMode::Reject
                } else {
                    FilterMode::Strip
                },
            ));
        } else {
            s.set_before_input_hook(move |event| {
                assert_eq!(
                    (
                        event.kind(),
                        event.replaced_scalars(),
                        event.resulting_scalars()
                    ),
                    (BeforeInputKind::InsertReplacement, 2, 6)
                );
                if mode == 2 {
                    BeforeInputDecision::Reject
                } else {
                    BeforeInputDecision::Replace(BeforeInputText::new("\r\n"))
                }
            });
        }
        let rev = s.document().revision();
        assert!(
            !s.status_command(EditorStatusCommand::SetEol(LineEnding::CrLf), 1, &mut cache)
                .unwrap()
        );
        assert_eq!(s.rope(), "a\n\nb");
        assert_eq!(s.document().revision(), rev);
        assert!(!s.document().history().can_undo());
        assert!(!s.status_snapshot().is_dirty);
        s.clear_before_input_hook();
        s.set_before_input_policy(BeforeInputPolicy::AllowAll);
        select(&mut s, &[SelectionRange::new(0, 4)]);
        s.backspace(2).unwrap();
        assert_eq!(s.status_snapshot().eol, LineEnding::Lf);
    }
}
#[test]
fn adjacent_instances_keep_separate_exits_after_merged_changes() {
    let mut s = surface("xx");
    select(
        &mut s,
        &[SelectionRange::new(0, 1), SelectionRange::new(1, 2)],
    );
    commit_template(&mut s, "${1:a}$0");
    s.insert_text("值", BeforeInputKind::InsertText, 2).unwrap();
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.rope(), "值值");
    assert_eq!(
        s.selection().ranges(),
        [SelectionRange::caret(3), SelectionRange::caret(6)]
    );
}
#[test]
fn linked_ime_replaces_only_active_mirrors_and_undoes_once() {
    let mut s = surface("");
    commit_template(&mut s, "${1:x} + $1$0");
    s.ime_set_preedit(Some(ActivePreedit::new(0, "拼", 3..3)));
    assert!(s.ime_commit("拼", 1).unwrap());
    assert_eq!(s.rope(), "拼 + 拼");
    assert_eq!(
        s.selection().ranges(),
        [SelectionRange::caret(3), SelectionRange::caret(9)]
    );
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.selection().primary().head, 9);
    s.undo().unwrap();
    assert_eq!(s.rope(), "x + x");
    assert_eq!(s.selection().len(), 2);
    let mut unrelated = surface("abc");
    select(
        &mut unrelated,
        &[SelectionRange::caret(0), SelectionRange::caret(2)],
    );
    unrelated.ime_set_preedit(Some(ActivePreedit::new(0, "拼", 3..3)));
    unrelated.ime_commit("拼", 1).unwrap();
    assert_eq!(unrelated.rope(), "拼abc");
}
#[test]
fn coincident_empty_tabstops_break_typing_groups() {
    let mut s = surface("");
    commit_template(&mut s, "$1$2$0");
    s.insert_text("a", BeforeInputKind::InsertText, 1).unwrap();
    assert!(key(&mut s, IdeKey::Tab));
    s.insert_text("b", BeforeInputKind::InsertText, 2).unwrap();
    assert!(s.undo().unwrap());
    assert_eq!(s.rope(), "a");
}
#[test]
fn dirty_tracks_exact_saved_content_even_across_rebalanced_chunks() {
    let long = "hello".repeat(3000);
    let mut s = surface(&long);
    s.insert_text("x", BeforeInputKind::InsertText, 1).unwrap();
    assert!(s.status_snapshot().is_dirty);
    s.backspace(2).unwrap();
    assert!(!s.status_snapshot().is_dirty);
    select(&mut s, &[SelectionRange::new(0, 2)]);
    s.insert_text("eh", BeforeInputKind::InsertText, 3).unwrap();
    assert!(s.status_snapshot().is_dirty);
    select(&mut s, &[SelectionRange::new(0, 2)]);
    s.insert_text("he", BeforeInputKind::InsertText, 4).unwrap();
    assert!(!s.status_snapshot().is_dirty);
    s.undo().unwrap();
    assert!(s.status_snapshot().is_dirty);
    s.redo().unwrap();
    assert!(!s.status_snapshot().is_dirty);
}
#[test]
fn eol_maps_pills_stops_and_markers_through_empty_lines_and_history() {
    let mut cache = bundled_text_cache();
    let mut s = surface("");
    commit_template(&mut s, "${1:a}\n$2\n$0b");
    s.set_inlay_hints(vec![hint(1), hint(2), hint(3)]);
    let mut diagnostics = RangeSetBuilder::new();
    diagnostics.add(3, 4, Decoration::wavy_underline(Color::WHITE));
    s.set_diagnostics(
        diagnostics.build(),
        vec![OverviewMarker::new(1, DiagnosticSeverity::Warning)],
    );
    let convert = EditorStatusCommand::SetEol(LineEnding::CrLf);
    assert!(s.status_command(convert, 1, &mut cache).unwrap());
    let anchors = |surface: &EditorViewportSurface| {
        surface
            .inlay_hints()
            .iter()
            .map(|h| h.anchor)
            .collect::<Vec<_>>()
    };
    assert_eq!(anchors(&s), [1, 3, 5]);
    assert!(s.undo().unwrap());
    assert_eq!(anchors(&s), [1, 2, 3]);
    assert!(s.redo().unwrap());
    assert_eq!(anchors(&s), [1, 3, 5]);
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.selection().primary().head, 3);
    assert!(key(&mut s, IdeKey::Tab));
    assert_eq!(s.selection().primary().head, 5);
    s.status_command(EditorStatusCommand::JumpNextDiagnostic, 2, &mut cache)
        .unwrap();
    assert_eq!(s.selection().primary().head, 5);
    let mut markers = surface("a\n\nb");
    markers.set_diagnostics(
        Default::default(),
        vec![OverviewMarker::new(1, DiagnosticSeverity::Warning)],
    );
    markers.status_command(convert, 1, &mut cache).unwrap();
    for expected in [3, 2] {
        markers
            .status_command(EditorStatusCommand::JumpNextDiagnostic, 2, &mut cache)
            .unwrap();
        assert_eq!(markers.selection().primary().head, expected);
        if expected == 3 {
            markers.undo().unwrap();
        }
    }
}

#[test]
fn horizontal_slices_share_measured_virtual_prefixes() {
    for ghost in ["suffix", "line 1\nsecond\nlast"] {
        let mut cache = bundled_text_cache();
        let mut s = surface(&"0".repeat(14_000));
        let bounds = Rect::new(0., 0., 500., 200.);
        let mut out = DrawList::new();
        s.set_inlay_hints(vec![InlayHint::themed(
            0,
            InlayHintKind::Type,
            "wide hint ".repeat(20),
        )]);
        s.set_ghost_text(ghost);
        s.prewarm(bounds, &mut cache, &mut out);
        let target = 600;
        let before = s
            .byte_rect(target, EditorAffinity::Downstream, &mut cache)
            .unwrap();
        assert!(before.x > 3000.);
        s.set_scroll(f64::from(before.x - 210.), 0.);
        out.clear();
        s.paint(bounds, 1., &mut cache, &mut out);
        assert!(s.cached_line_slice(0).unwrap().start > 0);
        let after = s
            .byte_rect(target, EditorAffinity::Downstream, &mut cache)
            .unwrap();
        assert!(
            (after.x - 210.).abs() < 0.75 && (before.y - after.y).abs() < 0.5,
            "{ghost}: {before:?} -> {after:?}"
        );
        let pos = [after.x + 0.1, after.y + after.height * 0.5];
        assert!(
            matches!(s.hit_test(pos,&mut cache),EditorSurfaceHit::Text{byte, ..} if byte==target)
        );
        s.byte_rect(13_000, EditorAffinity::Downstream, &mut cache)
            .unwrap();
        assert!(
            matches!(s.hit_test(pos,&mut cache),EditorSurfaceHit::Text{byte, ..} if byte==target)
        );
        s.byte_rect(13_000, EditorAffinity::Downstream, &mut cache)
            .unwrap();
        let explicit = s
            .byte_rect(target, EditorAffinity::Downstream, &mut cache)
            .unwrap();
        assert!(
            (explicit.x - after.x).abs() < 0.75 && (explicit.y - after.y).abs() < 0.5,
            "{ghost}: {explicit:?} {after:?}"
        );
    }
}

#[test]
fn themed_inlays_follow_light_palette_and_leave_parameter_gap() {
    let mut s = surface("8");
    let mut cache = bundled_text_cache();
    let mut out = DrawList::new();
    let bounds = Rect::new(0., 0., 320., 100.);
    s.set_inlay_hints(vec![InlayHint::themed(0, InlayHintKind::Parameter, "a:")]);
    for theme in [EditorSurfaceTheme::dark(), EditorSurfaceTheme::light()] {
        s.set_theme(theme);
        out.clear();
        s.paint(bounds, 1., &mut cache, &mut out);
        let luma = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let a = luma(theme.inlay_fill);
        let b = luma(theme.inlay_ink);
        assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
        let pill = out
            .commands()
            .iter()
            .find_map(|cmd| match cmd {
                DrawCmd::SdfQuad { fill, bounds, .. } if *fill == theme.inlay_fill => Some(*bounds),
                _ => None,
            })
            .unwrap();
        assert!(
            out.commands()
                .iter()
                .any(|cmd| matches!(cmd,DrawCmd::GlyphRun{color,..} if *color==theme.inlay_ink))
        );
        let caret = s.primary_caret_rect(&mut cache).unwrap();
        assert!(caret.x - (pill.x + pill.width) > 2.);
    }
    assert_eq!(s.theme().inlay_fill, Color::from_srgb8(230, 237, 247, 255));
}
