use crate::scene::{Mode, Projection};
use fret_editor::{SelectionSet, VisualAffinity};
use fret_editor_ai::{AiHunkId, GhostDiffAction, HunkState};
use fret_editor_diff::{HunkAction, HunkId};

use super::{CodeIdeWeb, frame::CpuFrame};

fn mount() -> CodeIdeWeb {
    let mut app = CodeIdeWeb::new();
    for font in [
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    ] {
        app.register_font(font).unwrap();
    }
    app
}
fn settle(app: &mut CodeIdeWeb) {
    for t in 0..500 {
        if app.paint(1440., 800., 1., t as f64 * 60.0).unwrap() < 0. {
            return;
        }
    }
    panic!("Did not park");
}
fn raster(app: &mut CodeIdeWeb) -> Vec<u8> {
    let mut cpu = CpuFrame::default();
    cpu.render(&mut app.cpu_frame()).unwrap();
    cpu.pixels
}
#[test]
fn rasterizes() {
    let mut app = mount();
    settle(&mut app);
    assert_eq!(app.snapshot().ready, 4);
    let pixels = raster(&mut app);
    assert!(color_count(&pixels, [37, 59, 46]) > 20000);
    assert!(color_count(&pixels, [61, 41, 44]) > 10000);
    assert!(app.renderer.list.glyphs().len() > 600);
    if let Some(path) = std::env::var_os("FRET_CODE_IDE_WEB_PNG") {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path);
        let mut png = png::Encoder::new(std::fs::File::create(&path).unwrap(), 1440, 800);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.set_compression(png::Compression::High);
        png.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        assert!(path.metadata().unwrap().len() <= 350_000);
    }
}

#[test]
fn default_stream_pauses_resumes_and_parks() {
    let mut a = mount();
    assert_eq!(a.scene.mode, Mode::Ghost);
    a.paint(1440., 800., 1., 0.).unwrap();
    assert_eq!(
        a.scene.stream.state(AiHunkId(0)),
        Some(HunkState::Streaming)
    );
    a.toggle_stream();
    settle(&mut a);
    let state = a.snapshot();
    assert!(state.streaming && state.paused && !state.can_accept);
    a.toggle_stream();
    settle(&mut a);
    assert_eq!(a.snapshot().ready, 4);
    assert_eq!(a.paint(1440., 800., 1., 40_000.).unwrap(), -1.);
    assert!(a.scene.ai.view.snapshot().top_occlusion_px() > 0.);
    assert!(a.scene.ai.view.snapshot().bands().len() >= 3);
    assert!(a.renderer.list.is_balanced());
    a.restart_stream();
    assert!(a.snapshot().streaming);
    settle(&mut a);
    assert_eq!(a.snapshot().ready, 4);
}

#[test]
fn large_source_uses_sliced_lexing_sticky_headers_folds_and_minimap() {
    let mut a = mount();
    a.set_mode("code").unwrap();
    assert!(a.snapshot().lines > 5000);
    assert_eq!(a.paint(1440., 800., 1., 0.).unwrap(), 0.);
    let v = &a.scene.code.view;
    assert!((1..=256).contains(&v.syntax_lines_scanned()));
    assert!(v.background_pending() && v.syntax_pass().is_none());
    settle(&mut a);
    let v = &mut a.scene.code.view;
    assert!(v.syntax_pass().is_some());
    assert!(v.syntax_lines_scanned() > 5000);
    assert!(v.snapshot().top_occlusion_px() > 0.);
    assert!(v.layout_regions().minimap_rect.width > 0.);
    let original = v.rope().clone();
    let line = v
        .structural_folds()
        .iter()
        .find(|f| f.range.start_line > 60)
        .unwrap()
        .range
        .start_line;
    assert!(v.toggle_fold_at(line));
    settle(&mut a);
    assert!(a.scene.code.view.snapshot().is_line_folded(line));
    assert!(a.scene.code.view.toggle_fold_at(line));
    a.key("CursorBelow", false).unwrap();
    assert_eq!(a.scene.code.view.selection().len(), 2);
    a.type_text("// ").unwrap();
    settle(&mut a);
    assert_eq!(
        a.scene.code.view.rope().len_bytes(),
        original.len_bytes() + 6
    );
    a.key("Undo", false).unwrap();
    assert_eq!(a.scene.code.view.rope(), &original);
    a.key("Redo", false).unwrap();
    assert_ne!(a.scene.code.view.rope(), &original);
}

#[test]
fn regex_steps_across_modules_wraps_and_recovers_after_invalid_input() {
    let mut a = mount();
    a.set_mode("code").unwrap();
    a.search("pub fn [a-z_]+");
    a.paint(1440., 800., 1., 0.).unwrap();
    assert!(a.snapshot().searching);
    settle(&mut a);
    let state = a.snapshot();
    assert!(!state.invalid && !state.searching);
    assert!(state.matches > 50);
    a.search_next(false);
    settle(&mut a);
    assert_eq!(a.snapshot().current, 1);
    assert!(a.copy_selections().unwrap().starts_with("pub fn "));
    assert!(!a.scene.code.view.search().window_matches().is_empty());
    a.search_next(true);
    settle(&mut a);
    assert_eq!(a.snapshot().current, state.matches);
    assert!(a.scene.code.view.status_snapshot().line > 5000);
    a.search("[");
    settle(&mut a);
    assert!(a.snapshot().invalid);
    assert_eq!(a.snapshot().matches, 0);
    a.search_next(false);
    a.search("pub mod");
    settle(&mut a);
    assert!(a.snapshot().matches >= 3);
    a.search_next(false);
    a.type_text("private").unwrap();
    settle(&mut a);
    assert!(!a.snapshot().invalid);
    assert_eq!(a.snapshot().current, 0);
}

#[test]
fn split_and_inline_share_revisions_and_follow_the_input_pane() {
    let mut a = mount();
    a.set_mode("diff-split").unwrap();
    settle(&mut a);
    let r = &a.scene.review;
    assert_ne!(r.base.view.document_key(), r.target.view.document_key());
    assert_ne!(r.target.view.document_key(), a.scene.ai.view.document_key());
    assert!(r.count() >= 3);
    assert!(!r.doc().unwrap().pairs().is_empty());
    assert!(a.wheel(&[100., 200.], &[0., 300.]));
    settle(&mut a);
    let r = &a.scene.review;
    let y = |v: &fret_editor::EditorView| v.snapshot().scroll_offset().1;
    let old = y(&r.base.view);
    assert!(old > 0. && (old - y(&r.target.view)).abs() < 1.);
    assert!(a.wheel(&[900., 200.], &[0., 100.]));
    settle(&mut a);
    let r = &a.scene.review;
    assert!(y(&r.base.view) > old && (y(&r.base.view) - y(&r.target.view)).abs() < 1.);
    let original = r.base.view.rope().clone();
    let modified = r.target.view.rope().clone();
    let count = r.count();
    a.navigate(false);
    assert_eq!(a.scene.review.index, 1);
    a.navigate(true);
    a.review_hunk(true, false, a.snapshot().review.unwrap())
        .unwrap();
    settle(&mut a);
    let r = &a.scene.review;
    assert_ne!(r.base.view.rope(), &original);
    assert_eq!(r.target.view.rope(), &modified);
    let accepted = r.base.view.rope().clone();
    a.set_mode("diff-inline").unwrap();
    settle(&mut a);
    assert_eq!(a.scene.review.count(), count - 1);
    assert!(!a.scene.review.target.view.snapshot().bands().is_empty());
    a.review_hunk(false, false, a.snapshot().review.unwrap())
        .unwrap();
    settle(&mut a);
    let r = &a.scene.review;
    assert_eq!(r.base.view.rope(), &accepted);
    assert_ne!(r.target.view.rope(), &modified);
    a.key("Undo", false).unwrap();
    assert_eq!(a.scene.review.target.view.rope(), &modified);
    a.set_mode("diff-split").unwrap();
    a.key("Undo", false).unwrap();
    assert_eq!(a.scene.review.base.view.rope(), &original);
    a.key("Redo", false).unwrap();
    a.key("Redo", false).unwrap();
    settle(&mut a);
    assert_eq!(a.scene.review.count(), count - 2);
}

#[test]
fn stale_comparison_cannot_write_even_after_an_identical_undo() {
    let mut a = mount();
    a.set_mode("diff-inline").unwrap();
    settle(&mut a);
    let r = &mut a.scene.review;
    let left = r.base.view.rope().clone();
    r.target.view.paste(" ", 1).unwrap();
    r.target.view.undo().unwrap();
    assert_eq!(r.target.view.rope(), r.doc().unwrap().target());
    assert!(r.resolve(HunkAction::Accept(HunkId::new(0)), 2).is_err());
    assert_eq!(r.base.view.rope(), &left);
}

#[test]
fn inline_buttons_use_the_painted_hunk_identity() {
    let mut a = mount();
    a.set_mode("diff-inline").unwrap();
    settle(&mut a);
    let r = &a.scene.review;
    let Some(Projection::Inline(inline)) = &r.projection else {
        panic!()
    };
    let v = &r.target.view;
    let hit = v
        .snapshot()
        .overlay_hits()
        .iter()
        .find(|hit| {
            matches!(
                inline.action_for(v, hit.action()),
                Some(HunkAction::Reject(_))
            )
        })
        .unwrap()
        .bounds();
    let before = v.rope().clone();
    assert!(
        a.pointer_down(&[hit.x + 3., hit.y + 3.], 1, false, false, false)
            .unwrap()
    );
    assert_ne!(a.scene.review.target.view.rope(), &before);
}

#[test]
fn ghost_overlay_commits_to_target_rebases_peers_and_reject_is_history_free() {
    let mut a = mount();
    settle(&mut a);
    let original = a.scene.ai.view.rope().clone();
    let base = a.scene.review.base.view.rope().clone();
    let anchor = |a: &CodeIdeWeb| {
        a.scene
            .stream
            .session
            .hunk(AiHunkId(1))
            .unwrap()
            .anchor_range()
            .start
    };
    let old = anchor(&a);
    let hit = a
        .scene
        .ai
        .view
        .snapshot()
        .overlay_hits()
        .iter()
        .find(|h| a.scene.stream.ghost.resolve_hit(h) == Some(GhostDiffAction::Accept(AiHunkId(0))))
        .unwrap()
        .bounds();
    a.pointer_down(&[hit.x + 5., hit.y + 4.], 1, false, false, false)
        .unwrap();
    settle(&mut a);
    assert_eq!(a.scene.stream.state(AiHunkId(0)), Some(HunkState::Accepted));
    assert!(anchor(&a) > old);
    assert_eq!(a.scene.review.base.view.rope(), &base);
    let accepted = a.scene.ai.view.rope().clone();
    assert_ne!(accepted, original);
    a.review_hunk(false, false, a.snapshot().review.unwrap())
        .unwrap();
    assert_eq!(a.scene.stream.state(AiHunkId(1)), Some(HunkState::Rejected));
    assert_eq!(a.scene.ai.view.rope(), &accepted);
    a.key("Undo", false).unwrap();
    assert_eq!(a.scene.ai.view.rope(), &original);
    a.key("Redo", false).unwrap();
    assert_eq!(a.scene.ai.view.rope(), &accepted);
}

#[test]
fn ghost_conflict_invalidates_only_the_touched_proposal() {
    let mut a = mount();
    settle(&mut a);
    let at = a
        .scene
        .stream
        .session
        .hunk(AiHunkId(0))
        .unwrap()
        .anchor_range()
        .start
        + 9;
    a.scene.ai.view.set_selection(SelectionSet::caret(at));
    a.type_text("x").unwrap();
    settle(&mut a);
    let state = a.snapshot();
    assert_eq!(state.conflicts, 1);
    assert_eq!(state.ready, 3);
    assert!(!state.can_accept);
    let edited = a.scene.ai.view.rope().clone();
    assert!(
        a.review_hunk(true, false, a.snapshot().review.unwrap())
            .is_err()
    );
    assert!(
        a.review_hunk(true, true, a.snapshot().review.unwrap())
            .is_err()
    );
    assert_eq!(a.scene.ai.view.rope(), &edited);
    a.review_hunk(false, true, a.snapshot().review.unwrap())
        .unwrap();
    assert_eq!(a.snapshot().hunks, 0);
    a.restart_stream();
    settle(&mut a);
    assert_eq!(a.snapshot().ready, 3);
    assert_eq!(a.scene.ai.view.rope(), &edited);
}

#[test]
fn accept_all_is_one_undo_and_reject_all_stops_the_transport() {
    let mut a = mount();
    settle(&mut a);
    let original = a.scene.ai.view.rope().clone();
    a.review_hunk(true, true, a.snapshot().review.unwrap())
        .unwrap();
    settle(&mut a);
    assert_eq!(a.snapshot().ready, 0);
    assert_eq!(a.scene.ai.view.rope(), a.scene.review.target.view.rope());
    a.key("Undo", false).unwrap();
    assert_eq!(a.scene.ai.view.rope(), &original);
    a.restart_stream();
    a.paint(1440., 800., 1., 40000.).unwrap();
    a.review_hunk(false, true, a.snapshot().review.unwrap())
        .unwrap();
    settle(&mut a);
    assert!(!a.snapshot().streaming);
    assert_eq!(a.snapshot().hunks, 0);
    assert_eq!(a.scene.ai.view.rope(), &original);
}

#[test]
fn ime_is_provisional_blur_discards_late_commits_and_paste_undoes() {
    let mut a = mount();
    settle(&mut a);
    a.focus(true);
    let before = a.scene.ai.view.rope().clone();
    assert!(a.composition_start().unwrap());
    assert!(a.composition_update("路径").unwrap());
    settle(&mut a);
    assert_eq!(a.scene.ai.view.rope(), &before);
    a.focus(false);
    assert!(!a.composition_end("路径").unwrap());
    assert_eq!(a.scene.ai.view.rope(), &before);
    a.focus(true);
    a.composition_start().unwrap();
    a.composition_update("路").unwrap();
    assert!(a.composition_end("路线").unwrap());
    assert_ne!(a.scene.ai.view.rope(), &before);
    a.key("Undo", false).unwrap();
    assert_eq!(a.scene.ai.view.rope(), &before);
    a.paste("// comment\n").unwrap();
    a.key("Undo", false).unwrap();
    assert_eq!(a.scene.ai.view.rope(), &before);
}

fn color_count(pixels: &[u8], rgb: [u8; 3]) -> usize {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3].iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= 2))
        .count()
}
#[test]
fn theme_switch_repaints_background_and_rust_keywords() {
    let mut a = mount();
    settle(&mut a);
    for (name, bg, keyword) in [
        ("dark", [20, 23, 30], [213, 163, 255]),
        ("light", [252, 253, 255], [132, 51, 175]),
        ("contrast", [0, 0, 0], [255, 235, 110]),
    ] {
        a.set_theme(name);
        settle(&mut a);
        let pixels = raster(&mut a);
        assert!(color_count(&pixels, bg) > 50000, "{name} background");
        assert!(color_count(&pixels, keyword) > 12, "{name} keyword");
    }
}
#[test]
fn malformed_input_and_window_blur_release_pointer_capture() {
    let mut a = mount();
    settle(&mut a);
    let at = a.scene.ai.view.rope().line_start_byte(12).unwrap();
    let r = a
        .scene
        .ai
        .view
        .snapshot()
        .byte_rect(at, VisualAffinity::Downstream)
        .unwrap();
    let pos = [r.x + 3., r.y + 3.];
    for bad in [&[][..], &[1.], &[f32::NAN, 3.], &[1., f32::INFINITY]] {
        assert!(!a.pointer_down(bad, 1, false, false, false).unwrap());
        assert!(a.pointer_down(&pos, 1, false, false, false).unwrap());
        assert!(a.dragging);
        assert!(!a.pointer_move(bad));
        assert!(!a.dragging);
        assert!(!a.wheel(&pos, bad));
        assert!(!a.wheel(bad, &pos));
    }
    a.pointer_down(&pos, 1, false, false, false).unwrap();
    a.pointer_move(&[260., 300.]);
    a.focus(false);
    assert!(!a.dragging);
    let selection = a.scene.ai.view.selection().clone();
    a.pointer_move(&[200., 480.]);
    assert_eq!(a.scene.ai.view.selection(), &selection);
}

#[test]
fn interrupted_stream_skips_conflicts_and_finishes_other_hunks() {
    let mut app = mount();
    for frame in 0..4 {
        app.paint(1100., 600., 1., frame as f64 * 60.).unwrap();
    }
    let hunk = app.scene.stream.session.hunk(AiHunkId(0)).unwrap();
    assert_eq!(hunk.state(), HunkState::Streaming);
    assert!(!hunk.replacement().is_empty());
    let at = hunk.anchor_range().start + 9;
    app.scene.ai.view.set_selection(SelectionSet::caret(at));
    app.type_text("x").unwrap();
    settle(&mut app);
    assert_eq!(app.snapshot().conflicts, 1);
    assert_eq!(app.snapshot().ready, 3);
    app.navigate(false);
    settle(&mut app);
    app.review_hunk(true, false, app.snapshot().review.unwrap())
        .unwrap();
    assert_eq!(
        app.scene.stream.state(AiHunkId(1)),
        Some(HunkState::Accepted)
    );
    app.restart_stream();
    settle(&mut app);
    assert_eq!(app.snapshot().ready, 2);
}

#[test]
fn clicking_modified_code_selects_that_hunk_in_both_projections() {
    let mut a = mount();
    a.set_mode("diff-split").unwrap();
    settle(&mut a);
    let r = &a.scene.review;
    let h = &r.doc().unwrap().hunks()[1];
    let y = r
        .target
        .view
        .snapshot()
        .line_screen_y_range(h.target_lines.start)
        .unwrap()
        .start;
    a.pointer_down(&[1020., y + 4.], 1, false, false, false)
        .unwrap();
    a.pointer_up();
    assert_eq!(a.snapshot().selected, 2);
    a.set_mode("diff-inline").unwrap();
    settle(&mut a);
    assert_eq!(a.snapshot().selected, 2);
    a.review_hunk(true, false, a.snapshot().review.unwrap())
        .unwrap();
    assert!(
        a.scene
            .review
            .base
            .view
            .rope()
            .find_from("if length <=", 0)
            .is_some()
    );
}

#[test]
fn minimap_scrub_and_real_gutter_press_use_scaled_geometry() {
    let mut app = mount();
    app.set_mode("code").unwrap();
    settle(&mut app);
    app.paint(950., 600., 2., 8000.).unwrap();
    let v = &mut app.scene.code.view;
    let y = v.scroll_offset().1;
    let row = v
        .structural_folds()
        .iter()
        .find_map(|fold| {
            let line = fold.range.start_line;
            let r = v.snapshot().line_screen_y_range(line)?;
            (r.start > 200. && r.end < 555.).then_some(line)
        })
        .unwrap();
    let arrow = v.fold_chevron_rect(row, &mut app.renderer.text).unwrap();
    app.pointer_down(
        &[arrow.x + arrow.width * 0.5, arrow.y + arrow.height * 0.5],
        1,
        false,
        false,
        false,
    )
    .unwrap();
    app.pointer_up();
    app.paint(950., 600., 2., 8100.).unwrap();
    assert!(app.scene.code.view.snapshot().is_line_folded(row));
    let map = app.scene.code.view.snapshot().minimap();
    assert!(map.total_visible_rows > 5000);
    let thumb = map.thumb_rect;
    let pos = [thumb.x + 5., thumb.y + thumb.height * 0.5];
    app.pointer_down(&pos, 1, false, false, false).unwrap();
    app.pointer_move(&[pos[0], pos[1] + 60.]);
    app.pointer_up();
    assert!(app.scene.code.view.scroll_offset().1 > y);
}

fn document(app: &mut CodeIdeWeb, text: &str) {
    app.set_mode("code").unwrap();
    app.key("SelectAll", false).unwrap();
    app.paste(text).unwrap();
}

#[test]
fn clipboard_multi_cursor_cut_is_exact_and_undoes_once() {
    use fret_editor::SelectionRange;
    let mut app = mount();
    document(&mut app, "abcd abcd");
    let v = &mut app.scene.code.view;
    v.set_selection(SelectionSet::from_ranges(
        [SelectionRange::new(7, 5), SelectionRange::new(0, 2)],
        0,
        v.rope(),
    ));
    assert_eq!(app.copy_selections().as_deref(), Some("ab\nab"));
    assert_eq!(app.cut_selections(|_| false), None);
    assert_eq!(app.scene.code.view.rope(), "abcd abcd");
    assert_eq!(
        app.cut_selections(|text| text == "ab\nab").as_deref(),
        Some("ab\nab")
    );
    assert_eq!(app.scene.code.view.rope(), "cd cd");
    app.key("Undo", false).unwrap();
    assert_eq!(app.scene.code.view.rope(), "abcd abcd");
    assert_eq!(app.copy_selections().as_deref(), Some("ab\nab"));
}

#[test]
fn clipboard_mixed_unicode_carets_empty_protected_and_read_only() {
    use fret_editor::SelectionRange;
    let mut app = mount();
    document(&mut app, "猫a🦀bc");
    let v = &mut app.scene.code.view;
    v.set_selection(SelectionSet::from_ranges(
        [
            SelectionRange::new(0, 3),
            SelectionRange::new(4, 8),
            SelectionRange::caret(9),
        ],
        2,
        v.rope(),
    ));
    assert_eq!(app.copy_selections().as_deref(), Some("猫\n🦀"));
    assert_eq!(app.cut_selections(|_| true).as_deref(), Some("猫\n🦀"));
    assert_eq!(app.scene.code.view.rope(), "abc");
    assert_eq!(app.scene.code.view.selection().primary().range(), 2..2);
    let rev = app.snapshot().revision;
    assert_eq!(app.copy_selections(), None);
    assert_eq!(app.cut_selections(|_| true), None);
    app.key("SelectAll", false).unwrap();
    app.scene.code.view.set_protected(true);
    assert_eq!(app.copy_selections(), None);
    assert_eq!(app.cut_selections(|_| true), None);
    assert_eq!(app.snapshot().revision, rev);
    app.set_mode("diff-split").unwrap();
    app.key("SelectAll", false).unwrap();
    let copied = app.copy_selections();
    assert!(copied.is_some());
    assert_eq!(app.cut_selections(|_| true), None);
    assert_eq!(app.copy_selections(), copied);
}

#[test]
fn idle_input_time_separates_undo_groups_even_when_frames_park() {
    let mut app = mount();
    document(&mut app, " ");
    app.key("SelectAll", false).unwrap();
    app.key("Delete", false).unwrap();
    app.advance_event_time(100.);
    app.type_text("a").unwrap();
    settle(&mut app);
    assert_eq!(app.paint(1440., 800., 1., 200.).unwrap(), -1.);
    app.advance_event_time(2100.);
    app.type_text("b").unwrap();
    assert_eq!(app.scene.code.view.rope(), "ab");
    app.key("Undo", false).unwrap();
    assert_eq!(app.scene.code.view.rope(), "a");
}

#[test]
fn split_search_switches_copy_focus_and_scroll_only_on_a_hit() {
    use fret_editor_diff::DiffPane;
    let mut app = mount();
    app.set_mode("diff-split").unwrap();
    settle(&mut app);
    app.pointer_down(&[200., 160.], 1, false, false, false)
        .unwrap();
    app.focus(true);
    app.key("SelectAll", false).unwrap();
    let original = app.copy_selections().unwrap();
    app.search("zzz_no_hit");
    settle(&mut app);
    assert!(!app.search_next(false));
    assert!(app.scene.left && app.scene.review.base.view.is_focused());
    assert_eq!(app.scene.review.leader, DiffPane::Left);
    assert_eq!(app.copy_selections().unwrap(), original);
    app.search("fn");
    settle(&mut app);
    assert!(app.search_next(false));
    assert!(!app.scene.left && !app.dragging);
    assert!(!app.scene.review.base.view.is_focused());
    assert!(app.scene.review.target.view.is_focused());
    assert_eq!(app.scene.review.leader, DiffPane::Right);
    assert_eq!(app.copy_selections().as_deref(), Some("fn"));
}

#[test]
fn review_requires_a_fresh_presentation_even_when_ids_or_revisions_repeat() {
    for mode in ["diff-split", "diff-inline", "ai-ghost"] {
        let mut app = mount();
        app.set_mode(mode).unwrap();
        settle(&mut app);
        let presented = app.snapshot().review.unwrap();
        let count = app.snapshot().hunks;
        app.navigate(false);
        assert!(app.review_hunk(true, false, presented).is_err());
        settle(&mut app);
        let presented = app.snapshot().review.unwrap();
        // Ghost rejection keeps the same revision. Diff acceptance can reuse the same index.
        let accept = mode != "ai-ghost";
        app.review_hunk(accept, false, presented).unwrap();
        assert!(app.snapshot().review.is_none());
        assert!(app.review_hunk(accept, false, presented).is_err());
        assert_eq!(app.snapshot().hunks, count - 1);
        settle(&mut app);
        assert!(app.review_hunk(accept, false, presented).is_err());
        app.review_hunk(accept, false, app.snapshot().review.unwrap())
            .unwrap();
        assert_eq!(app.snapshot().hunks, count - 2);
    }
}

#[test]
fn multiline_scroll_paints_only_the_shared_index_with_exact_window_parity() {
    let mut app = mount();
    app.set_mode("code").unwrap();
    settle(&mut app);
    let lines = app.snapshot().lines;
    assert!(lines > 6000);
    app.scene
        .code
        .view
        .scroll_line_to_viewport_y(lines - 80, 0.);
    app.search(r"\s+");
    app.paint(1440., 800., 1., 0.).unwrap();
    assert!(app.snapshot().searching);
    assert!(app.scene.code.view.search().window_matches().is_empty());
    settle(&mut app);
    let v = &app.scene.code.view;
    let search = v.search();
    assert!(search.is_cooperative() && !search.is_scan_truncated());
    let expected: Vec<_> = search
        .compiled_regex()
        .unwrap()
        .find_all(&v.rope().to_string())
        .iter()
        .map(|caps| fret_editor::SearchMatch::from(caps.full_match()))
        .collect();
    assert_eq!(expected, search.indexed_matches());
    assert_eq!(app.snapshot().matches, expected.len());
    let index = search.indexed_matches().as_ptr();
    for offset in 0..8 {
        app.scene
            .code
            .view
            .scroll_line_to_viewport_y(lines - 80 + offset * 3, 0.);
        app.paint(1440., 800., 1., 1000. + offset as f64 * 16.)
            .unwrap();
        let v = &app.scene.code.view;
        assert_eq!(v.background_matches().as_ptr(), index);
        let ranges: Vec<_> = v
            .snapshot()
            .display_map()
            .paragraphs()
            .flat_map(|(_, map, _, _)| map.runs())
            .map(|r| r.document())
            .collect();
        let visible = expected
            .iter()
            .filter(|m| ranges.iter().any(|r| m.start < r.end && m.end > r.start));
        assert!(!v.search().window_matches().is_empty());
        assert!(v.search().window_matches().iter().eq(visible));
    }
}

#[test]
fn conflicted_proposal_follows_insertions_and_deletions_above_it() {
    use fret_editor::SelectionRange;
    let mut app = mount();
    settle(&mut app);
    let id = AiHunkId(1);
    let at = app
        .scene
        .stream
        .session
        .hunk(id)
        .unwrap()
        .display_anchor()
        .unwrap()
        .start;
    let old_line = app.scene.ai.view.rope().byte_to_line(at);
    app.scene
        .ai
        .view
        .set_selection(SelectionSet::caret(at + 10));
    app.type_text("x").unwrap();
    assert!(matches!(
        app.scene.stream.state(id),
        Some(HunkState::Conflicted { .. })
    ));
    app.scene.ai.view.set_selection(SelectionSet::caret(0));
    app.paste(&"// extra\n".repeat(40)).unwrap();
    for shift in [40, 32] {
        if shift == 32 {
            let end = app.scene.ai.view.rope().line_start_byte(8).unwrap();
            app.scene
                .ai
                .view
                .set_selection(SelectionSet::single(SelectionRange::new(0, end)));
            app.cut_selections(|_| true).unwrap();
        }
        let line = old_line + shift;
        let h = app.scene.stream.session.hunk(id).unwrap();
        assert_eq!(
            app.scene
                .ai
                .view
                .rope()
                .byte_to_line(h.display_anchor().unwrap().start),
            line
        );
        app.scene.select_proposal(AiHunkId(0));
        app.navigate(false);
        settle(&mut app);
        assert_eq!(app.scene.stream.selected, Some(id));
        assert!(app.renderer.has_label(&format!("Line {}", line + 1)));
        let frame = app.scene.ai.view.snapshot();
        let row = frame.line_screen_y_range(line).unwrap();
        let y = (row.start + row.end) / 2.;
        let x = frame.regions().gutter_rect.x + 5.;
        assert!(app.renderer.list.commands().iter().any(|cmd| matches!(cmd,
            fret_render::DrawCmd::SdfQuad {bounds, ..} if bounds.x == x && bounds.y == y - 3. && bounds.width == 6.)));
        app.scene.stream.selected = Some(AiHunkId(0));
        app.pointer_down(&[220., y], 1, false, false, false)
            .unwrap();
        app.pointer_up();
        assert_eq!(app.scene.stream.selected, Some(id));
        app.navigate(false);
        app.navigate(true);
        assert_eq!(app.scene.stream.selected, Some(id));
    }
}
