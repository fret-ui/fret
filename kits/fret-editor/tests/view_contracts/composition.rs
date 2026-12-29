#![forbid(unsafe_code)]
use super::*;
use fret_core::text::TextDecorationStyle as Style;
use fret_render::{DrawCmd, QuadPattern};

fn horizontal(source: &str) -> EditorView {
    let mut v = EditorView::new(
        source,
        EditorViewConfig::default().with(|c| {
            c.word_wrap = false;
            c.show_minimap = false;
            c.horizontal_slice_threshold_bytes = 2048;
            c.horizontal_slice_margin_px = 0.;
        }),
        EditorTheme::dark(),
    );
    v.set_focused(true, 0);
    v
}
fn compose(
    v: &mut EditorView,
    text: &str,
    selection: [usize; 2],
    range: Option<Utf16Range>,
    styles: Vec<PreeditClause>,
) {
    let mut request = marked(stamp(v), text, selection, range);
    let TextInputRequest::SetMarkedText { clauses, .. } = &mut request else {
        unreachable!()
    };
    *clauses = styles;
    assert_eq!(v.apply_input(request), Ok(TextInputOutcome::Applied));
}
fn clause(a: usize, b: usize, style: Style, selected: bool) -> PreeditClause {
    PreeditClause::new(
        Utf16Range::new(a, b),
        if selected {
            PreeditClauseStyle::TargetSelected
        } else {
            PreeditClauseStyle::Raw
        },
        style,
    )
}
#[test]
fn clauses_preserve_patterns_priority_tab_ink_and_shape_cache() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal("a");
    v.set_selection(SelectionSet::caret(1));
    v.prepare_frame(bounds(), &mut cache);
    let text = "b🌏\tcd";
    compose(&mut v, text, [5, 1], None, vec![]);
    v.prepare_frame(bounds(), &mut cache);
    let misses = v.shaped_cache_stats().misses;
    compose(
        &mut v,
        text,
        [5, 1],
        None,
        vec![
            clause(0, 1, Style::Solid, true),
            clause(1, 3, Style::Wavy, true),
            clause(1, 4, Style::Dotted, false),
            clause(4, 5, Style::Dashed, false),
        ],
    );
    let mut list = DrawList::new();
    v.paint(bounds(), 1., &mut cache, &mut list);
    assert_eq!(v.shaped_cache_stats().misses, misses);
    assert_eq!(public(&v).selection_utf16(), [6, 2]);
    let color = v.theme().ime_preedit_underline;
    let strokes: Vec<_> = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::SdfQuad {
                bounds,
                fill,
                paint,
                ..
            } if *fill == color => Some((*bounds, paint.and_then(|id| list.quad_pattern(id)))),
            _ => None,
        })
        .collect();
    assert_eq!(strokes.len(), 5, "{strokes:?}");
    assert_eq!(strokes[0].0.height, 2.);
    assert_eq!(strokes[4].0.height, 1.);
    assert!(matches!(
        strokes[1].1,
        Some(QuadPattern::WavyUnderline { thickness: 2., .. })
    ));
    assert_eq!(strokes[1].0.height, 6.);
    assert!(matches!(
        strokes[2].1,
        Some(QuadPattern::DottedUnderline { thickness: 1., .. })
    ));
    assert!(matches!(
        strokes[3].1,
        Some(QuadPattern::DashedUnderline { thickness: 1., .. })
    ));
    let tab = v.bounds_for_range(Utf16Range::new(4, 5)).unwrap().rect();
    assert_eq!((strokes[2].0.x, strokes[2].0.width), (tab.x, tab.width));
    assert!(
        strokes
            .iter()
            .all(|(r, _)| r.y + r.height <= tab.y + tab.height + 0.01)
    );
}
#[test]
fn projected_mark_rebases_clauses_only_for_a_left_crlf_join() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (doc, at, text, delta) in [
        ("a\rb", 2, "\n🌏", 1),
        ("a\nb", 1, "🌏\r", 0),
        ("a\rX\nb", 2, "\n🌏\r", 1),
    ] {
        let mut v = horizontal(doc);
        let end = at + usize::from(doc.contains('X'));
        let units = text.encode_utf16().count();
        compose(
            &mut v,
            text,
            [units, units],
            Some(Utf16Range::new(at, end)),
            vec![clause(0, units, Style::Dashed, true)],
        );
        for prepared in [false, true] {
            if prepared {
                v.prepare_frame(bounds(), &mut cache);
            }
            let projection = public(&v);
            let mark = projection.marked().unwrap();
            assert_eq!(
                mark.range(),
                Utf16Range::new(at - delta, at + units + usize::from(text.ends_with('\r')))
            );
            assert_eq!(
                mark.clauses(),
                &[clause(delta, delta + units, Style::Dashed, true)]
            );
        }
        v.ime_commit(text, 0).unwrap();
        assert_eq!(
            v.rope().to_string(),
            format!("{}{text}{}", &doc[..at], &doc[end..])
        );
    }
}
#[test]
fn clipped_and_protected_compositions_never_publish_clause_text() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for protected in [false, true] {
        let mut v = horizontal("");
        v.set_config(
            v.config()
                .clone()
                .with(|c| c.projection.max_window_bytes = 4),
        );
        v.set_protected(protected);
        compose(
            &mut v,
            "🌏secret",
            [2, 2],
            None,
            vec![clause(0, 8, Style::Wavy, true)],
        );
        v.prepare_frame(bounds(), &mut cache);
        if protected {
            assert!(matches!(
                v.input_projection(),
                TextInputProjection::Protected(_)
            ));
            for (_, map, _, _) in v.snapshot().display_map().paragraphs() {
                assert!(map.text().is_none());
                assert!(map.preedit_clusters().next().is_none());
            }
        } else {
            let p = public(&v);
            assert!(p.marked().unwrap().clauses().is_empty());
        }
    }
}
#[test]
fn horizontal_reveal_uses_directed_mark_focus_and_respects_manual_scroll() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for len in [2048, 2049, 5000] {
        for at in [0, 511, 512, 513, 1023, 1024, 1025, len] {
            for (text, sel) in [
                ("abc", [3, 3]),
                ("中\t🌏", [4, 4]),
                ("🌏\tX", [4, 2]),
                ("\t中", [2, 0]),
            ] {
                let mut v = horizontal(&"a".repeat(len));
                v.prepare_frame(bounds(), &mut cache);
                if at < len / 2 {
                    v.set_scroll(1e6, 0.);
                }
                compose(&mut v, text, sel, Some(Utf16Range::new(at, at)), vec![]);
                v.ensure_primary_caret_visible(&mut cache);
                let f = v.prepare_frame(bounds(), &mut cache);
                let caret = f
                    .primary_caret()
                    .unwrap_or_else(|| panic!("{len} {at} {text:?} {sel:?}"));
                let code = f.regions().code_rect;
                assert!(
                    caret.x >= code.x && caret.x + caret.width <= code.x + code.width,
                    "{len} {at} {text:?} {sel:?} {caret:?}"
                );
                assert_eq!(
                    f.display_map()
                        .paragraphs()
                        .filter(|(_, m, _, _)| m
                            .runs()
                            .iter()
                            .any(|r| r.kind() == TransformKind::Preedit))
                        .count(),
                    1
                );
                let pos = at + sel[1];
                assert_eq!(
                    v.bounds_for_range(Utf16Range::new(pos, pos))
                        .unwrap()
                        .rect(),
                    caret
                );
                let away = if at < len / 2 {
                    v.current_scroll_limits().0
                } else {
                    0.
                };
                v.set_scroll(away, 0.);
                for _ in 0..2 {
                    v.prepare_frame(bounds(), &mut cache);
                    assert!((v.scroll_offset().0 - away).abs() < 0.1);
                }
                if len > 2048 {
                    assert!(v.snapshot().display_map().paragraphs().all(|(_, m, _, _)| {
                        m.runs().iter().all(|r| r.kind() != TransformKind::Preedit)
                    }));
                }
                v.ensure_primary_caret_visible(&mut cache);
                assert!(
                    v.prepare_frame(bounds(), &mut cache)
                        .primary_caret()
                        .is_some()
                );
            }
        }
    }
}
#[test]
fn spliced_graphemes_match_committed_columns_without_expanding_replacement() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (left, hidden, mark, right) in [
        ("e", "", "\u{301}", ""),
        ("👩", "", "\u{200d}💻", ""),
        ("🇺", "", "🇸", ""),
        ("👩", "X", "\u{200d}", "💻"),
        ("🇺", "X", "", "🇸"),
    ] {
        let prefix = format!("{}{left}", "a".repeat(512 - left.len()));
        let suffix = format!("{right}\tX{}", "b".repeat(2200));
        let mut v = horizontal(&format!("{prefix}{hidden}{suffix}"));
        let range = prefix.len()..prefix.len() + hidden.len();
        v.ime_begin_or_update(
            ActivePreedit::new(range.start, mark, mark.len()..mark.len())
                .with_replace_range(range.clone()),
        )
        .unwrap();
        let wide = Rect::new(0., 0., 50000., 80.);
        v.prepare_frame(wide, &mut cache);
        let frame = v.snapshot();
        let (map, run, paragraph, origin) = frame
            .display_map()
            .paragraphs()
            .find_map(|(_, m, paragraph, origin)| {
                m.runs()
                    .iter()
                    .find(|r| r.kind() == TransformKind::Preedit)
                    .map(|r| (m, r, paragraph, origin))
            })
            .unwrap();
        assert_eq!(run.document(), range);
        assert_eq!(&map.text().unwrap()[run.display()], mark);
        let cluster = format!("{left}{mark}{right}");
        assert!(map.text().unwrap().contains(&cluster));
        if !mark.is_empty() {
            let ink = map.preedit_clusters().next().unwrap().1;
            assert_eq!(ink.len(), cluster.len());
            let expected = paragraph.selection_bounds(ink).unwrap().translated(origin);
            let units = prefix.encode_utf16().count();
            let native = v
                .bounds_for_range(Utf16Range::new(units, units + mark.encode_utf16().count()))
                .unwrap();
            assert_eq!(native.rect(), expected);
        }
        let text = |f: &PreparedViewportSnapshot| {
            f.display_map()
                .paragraphs()
                .map(|(_, m, _, _)| m.text().unwrap())
                .collect::<String>()
        };
        let preview = text(frame);
        v.ime_commit(mark, 0).unwrap();
        assert_eq!(v.rope().to_string(), format!("{prefix}{mark}{suffix}"));
        assert_eq!(preview, text(v.prepare_frame(wide, &mut cache)));
    }
}
#[test]
fn horizontal_gutter_and_paint_only_line_highlights_survive_absent_chunks() {
    let mut v = horizontal(&format!(
        "{}\ninside\n{}",
        "a".repeat(2100),
        "b".repeat(5000)
    ));
    v.toggle_fold_range(FoldRange::new(0, 1));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    v.set_scroll(1e6, 0.);
    v.prepare_frame(bounds(), &mut cache);
    let misses = v.shaped_cache_stats().misses;
    let color = Color::from_srgb8(12, 34, 56, 78);
    let mut highlight = line_highlight(color);
    assert_eq!(highlight.style_class(), StyleClass::PaintOnly);
    assert!(highlight.metrics.is_none());
    highlight.paint.foreground = Some(palette_color(Color::WHITE));
    let mut marks = RangeSetBuilder::new();
    marks.add_point(0, highlight);
    v.set_diagnostics(marks.build(), vec![]);
    v.set_git_diffs(vec![GitDiffMarker::new(0, GitDiffKind::Added)]);
    let mut list = DrawList::new();
    v.paint(bounds(), 1., &mut cache, &mut list);
    assert_eq!(v.shaped_cache_stats().misses, misses);
    let f = v.snapshot();
    assert!(
        f.display_map()
            .paragraphs()
            .all(|(line, _, _, _)| line != 0)
    );
    let r = f.regions();
    let y = f.line_screen_y_range(0).unwrap();
    assert!(matches!(
        f.hit_test([r.line_number_rect.x + 5., y.start + 5.]),
        EditorViewHit::GutterLineNumber { doc_line: 0 }
    ));
    assert!(matches!(
        f.hit_test([r.fold_column_rect.x + 5., y.start + 5.]),
        EditorViewHit::GutterFoldChevron {
            doc_line: 0,
            collapsed: true
        }
    ));
    let fills = |ink| {
        list.commands().iter().filter_map(move |cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. } if *fill == ink => Some(*bounds),
            _ => None,
        })
    };
    assert_eq!(
        fills(color).collect::<Vec<_>>(),
        [Rect::new(
            r.code_rect.x,
            y.start,
            r.code_rect.width,
            y.end - y.start
        )]
    );
    assert!(fills(f.theme().git_added).any(|b| b.y == y.start && b.width == 3.));
    assert!(fills(Color::WHITE).any(|b| b.y == y.start && b.width == 2.));
}

#[test]
fn sliced_tabs_continue_after_owner_labels_and_ghost_text() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let source = format!("{}\tX{}", "a".repeat(512), "y".repeat(2200));
    for ghost in [true, false] {
        let mut v = horizontal(&source);
        if ghost {
            v.set_ghost_text("中x");
        } else {
            let mut labels = RangeSetBuilder::new();
            labels.add_point(
                0,
                Decoration::inlay(
                    "中x",
                    palette_color(Color::WHITE),
                    palette_color(Color::BLACK),
                ),
            );
            v.set_owner_decorations(BlockOwnerId::new(5), labels.build());
        }
        let frame = v.prepare_frame(Rect::new(0., 0., 30000., 80.), &mut cache);
        {
            let mut paragraphs = frame.display_map().paragraphs();
            assert!(
                paragraphs
                    .next()
                    .unwrap()
                    .1
                    .text()
                    .unwrap()
                    .starts_with("中x")
            );
            assert!(
                paragraphs
                    .next()
                    .unwrap()
                    .1
                    .text()
                    .unwrap()
                    .starts_with(" X")
            );
        }
        if ghost {
            v.set_selection(SelectionSet::caret(514));
            let frame = v.prepare_frame(Rect::new(0., 0., 30000., 80.), &mut cache);
            assert!(
                frame
                    .display_map()
                    .paragraphs()
                    .nth(1)
                    .unwrap()
                    .1
                    .text()
                    .unwrap()
                    .starts_with("    X中x")
            );
        }
    }
}

#[test]
fn expanded_tabs_retain_the_next_combining_cluster_and_utf8_offsets() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal("a");
    let mark = "\t\u{301}🌏";
    compose(&mut v, mark, [4, 4], Some(Utf16Range::new(1, 1)), vec![]);
    let frame = v.prepare_frame(bounds(), &mut cache);
    let (_, map, _, _) = frame.display_map().paragraphs().next().unwrap();
    let spans: Vec<_> = map
        .preedit_clusters()
        .map(|(raw, ink)| (&mark[raw], &map.text().unwrap()[ink]))
        .collect();
    assert_eq!(spans, [("\t", "   "), ("\u{301}", "\u{301}"), ("🌏", "🌏")]);
}

fn projected_text(f: &PreparedViewportSnapshot) -> String {
    f.display_map()
        .paragraphs()
        .map(|(_, m, _, _)| m.text().unwrap())
        .collect()
}

#[test]
fn projected_cluster_ending_at_slice_limit_has_one_owner() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for edge in [512, 1024, 4096] {
        for (left, mark) in [("🇺", "🇸"), ("e", "\u{301}")] {
            let prefix = "a".repeat(edge - left.len() - mark.len()) + left;
            let at = prefix.len();
            let units = prefix.encode_utf16().count();
            let suffix = if edge == 4096 { 34000 } else { 2500 };
            let mut v = horizontal(&format!("{prefix}\tX{}", "b".repeat(suffix)));
            v.set_config(v.config().clone().with(|c| c.word_wrap = edge == 4096));
            let wide = Rect::new(0., 0., 65000., 400.);
            let n = mark.encode_utf16().count();
            compose(
                &mut v,
                mark,
                [n, n],
                Some(Utf16Range::new(units, units)),
                vec![],
            );
            let f = v.prepare_frame(wide, &mut cache);
            let text = projected_text(f);
            let ink = f
                .display_map()
                .paragraphs()
                .flat_map(|(_, m, _, _)| m.preedit_clusters())
                .collect::<Vec<_>>();
            assert_eq!(ink.len(), 1);
            assert_eq!(ink[0].1.len(), left.len() + mark.len());
            assert!(text[edge..].starts_with("  X"));
            let range = Utf16Range::new(units, units + n);
            let preview = v.bounds_for_range(range).unwrap();
            assert_eq!(preview.actual(), range);
            let focus = v.primary_caret_rect(&mut cache).unwrap();
            assert_eq!(Some(focus), v.snapshot().primary_caret());
            v.ime_commit(mark, 0).unwrap();
            assert_eq!(projected_text(v.prepare_frame(wide, &mut cache)), text);
            assert_eq!(v.rope().snap_grapheme_floor(at), at - left.len());
            let committed = v
                .bounds_for_range(Utf16Range::new(
                    units - left.encode_utf16().count(),
                    units + n,
                ))
                .unwrap();
            assert_eq!(committed.rect(), preview.rect());
        }
    }
}

#[test]
fn nonempty_native_range_at_mark_end_uses_following_source() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (start, end, mark) in [
        (511, 512, "X"),
        (511, 511, "X"),
        (511, 512, ""),
        (512, 512, ""),
    ] {
        let mut v = horizontal(&"a".repeat(3000));
        compose(
            &mut v,
            mark,
            [0, 0],
            Some(Utf16Range::new(start, end)),
            vec![],
        );
        v.prepare_frame(Rect::new(0., 0., 16000., 100.), &mut cache);
        let at = start + mark.len();
        let query = Utf16Range::new(at, at + 1);
        let b = v.bounds_for_range(query).unwrap();
        assert_eq!(b.actual(), query);
        let mut source = None;
        v.snapshot()
            .selection_rects(end..end + 1, |r| source = Some(r));
        assert_eq!(Some(b.rect()), source);
        assert!(v.bounds_for_range(Utf16Range::new(at, at)).is_ok());
    }
}

#[test]
fn pure_insertion_exports_full_mark_at_slice_edge_and_eof() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for at in [509, 512, 3000] {
        let mut v = horizontal(&"a".repeat(3000));
        compose(&mut v, "abc", [3, 3], Some(Utf16Range::new(at, at)), vec![]);
        let f = v.prepare_frame(Rect::new(0., 0., 50000., 100.), &mut cache);
        let expected = f
            .display_map()
            .paragraphs()
            .find_map(|(_, m, p, o)| {
                let run = m
                    .runs()
                    .iter()
                    .find(|r| r.kind() == TransformKind::Preedit)?;
                Some(p.selection_bounds(run.display()).unwrap().translated(o))
            })
            .unwrap();
        let range = Utf16Range::new(at, at + 3);
        let b = v.bounds_for_range(range).unwrap();
        assert_eq!(b.actual(), range);
        assert_eq!(b.rect(), expected);
        let a = v.project_windowed_a11y(&mut cache);
        let exported = a
            .runs()
            .iter()
            .map(|r| &a.ime().window_text()[r.window_bytes.clone()])
            .collect::<String>();
        assert_eq!(exported, a.ime().window_text());
        assert_eq!(&exported[at..at + 3], "abc");
    }
}

#[test]
fn hard_break_reveals_both_rows_and_resets_following_slices() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let narrow = Rect::new(0., 0., 220., 140.);
    for suffix in [0, 1600] {
        let mut v = horizontal(&format!("{}{}", "a".repeat(2559), "b".repeat(suffix)));
        v.prepare_frame(narrow, &mut cache);
        let left = v.snapshot().primary_caret().unwrap().x;
        for focus in [1, 5] {
            compose(
                &mut v,
                "abc\nx",
                [focus, focus],
                (focus == 1).then_some(Utf16Range::new(2559, 2559)),
                vec![],
            );
            v.ensure_primary_caret_visible(&mut cache);
            let f = v.prepare_frame(narrow, &mut cache);
            let caret = f.primary_caret().unwrap();
            assert!(
                (left..narrow.width).contains(&caret.x),
                "{caret:?} {focus} {suffix}"
            );
            if focus == 1 {
                assert!(f.scroll_offset().0 > 15000.);
                let mark = v
                    .bounds_for_range(Utf16Range::new(2559, 2562))
                    .unwrap()
                    .rect();
                let mut list = DrawList::new();
                v.paint(narrow, 1., &mut cache, &mut list);
                let ink = v.theme().ime_preedit_underline;
                let strokes = list
                    .commands()
                    .iter()
                    .filter_map(|cmd| match cmd {
                        DrawCmd::SdfQuad { bounds, fill, .. } if *fill == ink => Some(*bounds),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert!(
                    strokes.iter().any(|r| (r.x - mark.x).abs() < 0.5),
                    "{mark:?} {strokes:?}"
                );
            } else {
                assert!(caret.y > 0.);
                let r = v
                    .bounds_for_range(Utf16Range::new(2563, 2564))
                    .unwrap()
                    .rect();
                assert!(
                    (r.x - left + v.scroll_offset().0 as f32).abs() < 0.1,
                    "{r:?} {left}"
                );
            }
        }
        if suffix > 0 {
            let wide = Rect::new(0., 0., 60000., 120.);
            let f = v.prepare_frame(wide, &mut cache);
            let at = f.byte_rect(2600, VisualAffinity::Downstream).unwrap();
            assert!(matches!(
                f.hit_test([at.x + 0.1, at.y + 4.]),
                EditorViewHit::Text {
                    byte: 2600,
                    visual_line: 1,
                    ..
                }
            ));
            let tail = f
                .byte_rect(2559 + suffix, VisualAffinity::Upstream)
                .unwrap();
            v.ime_commit("abc\nx", 0).unwrap();
            let committed = v
                .prepare_frame(wide, &mut cache)
                .byte_rect(2564 + suffix, VisualAffinity::Upstream)
                .unwrap();
            assert!(
                (tail.x - committed.x).abs() < 1. && tail.y == committed.y,
                "{tail:?} {committed:?}"
            );
        }
    }
}

#[test]
fn temporary_multiline_splice_never_publishes_a_fold_placeholder() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut v = horizontal(&format!("a\n{}", "b".repeat(2700)));
    compose(&mut v, "X", [1, 1], Some(Utf16Range::new(1, 2)), vec![]);
    let wide = Rect::new(0., 0., 50000., 120.);
    let f = v.prepare_frame(wide, &mut cache);
    let preview = projected_text(f);
    assert!(
        f.display_map()
            .paragraphs()
            .all(|(_, m, _, _)| m.runs().iter().all(|r| r.kind() != TransformKind::Fold))
    );
    assert!(matches!(
        f.hit_test([f.regions().fold_column_rect.x + 3., 6.]),
        EditorViewHit::GutterLineNumber { .. }
    ));
    v.ime_commit("X", 0).unwrap();
    assert_eq!(preview, projected_text(v.prepare_frame(wide, &mut cache)));
}

#[test]
fn source_anchors_survive_empty_and_grapheme_joining_splices() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (left, mark, right) in [("a", "", "b"), ("🇺", "", "🇸"), ("👩", "\u{200d}", "💻")]
    {
        let mut v = horizontal(&format!("{left}XY{right}"));
        let start = left.len();
        let owner = v.fresh_band_owner();
        let mut marks = RangeSetBuilder::new();
        let mut hints = Vec::new();
        for (i, name) in ["left", "hidden", "right"].into_iter().enumerate() {
            let at = start + i;
            hints.push(InlayHint::themed(at, InlayHintKind::Type, name));
            let mut label = Decoration::inlay(
                name,
                palette_color(Color::WHITE),
                palette_color(Color::BLACK),
            );
            let mut style = MetricStyle::default();
            style.inline_width = Some(10.);
            label.metrics = Some(style);
            marks.add_point(at, label);
        }
        v.set_inlay_hints(hints);
        v.set_owner_decorations(owner, marks.build());
        v.ime_begin_or_update(
            ActivePreedit::new(start, mark, 0..0).with_replace_range(start..start + 2),
        )
        .unwrap();
        let f = v.prepare_frame(bounds(), &mut cache);
        let (_, m, p, _) = f.display_map().paragraphs().next().unwrap();
        let labels = m
            .runs()
            .iter()
            .filter(|r| r.kind() == TransformKind::Inlay)
            .map(|r| r.document().start)
            .collect::<Vec<_>>();
        assert_eq!(labels, [start, start, start + 2, start + 2]);
        let mut ids = Vec::new();
        m.inline_boxes_for_owner(owner, p, |id, _| ids.push(id as usize));
        assert_eq!(ids, [start, start + 2]);
        assert!(!m.text().unwrap().contains("hidden"));
    }
}

#[test]
fn exhausted_code_row_and_gutter_drags_use_logical_bounds() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let source = format!("{}\n{}", "a".repeat(2100), "b".repeat(5000));
    let mut v = horizontal(&source);
    v.prepare_frame(bounds(), &mut cache);
    v.set_scroll(1e6, 0.);
    let f = v.prepare_frame(bounds(), &mut cache);
    let x = f.regions().code_rect.x + 40.;
    let gutter = f.regions().line_number_rect.x + 4.;
    let y = [0, 1].map(|line| f.line_screen_y_range(line).unwrap().start + 5.);
    assert!(matches!(
        f.hit_test([x, y[0]]),
        EditorViewHit::Text {
            doc_line: 0,
            byte: 2100,
            inside_text: false,
            ..
        }
    ));
    v.pointer_down([x, y[0]], 1, EditorModifiers::default(), 0, &mut cache);
    v.pointer_up();
    assert_eq!(v.selection().primary().head, 2100);
    for i in [1, 0] {
        v.set_scroll(1e6, 0.);
        v.prepare_frame(bounds(), &mut cache);
        v.pointer_down([gutter, y[i]], 1, EditorModifiers::default(), 0, &mut cache);
        v.pointer_move([gutter, y[1 - i]], &mut cache);
        v.pointer_up();
        let range = v.selection().primary();
        assert_eq!(range.range(), 0..source.len());
        assert_eq!(range.head, if i == 1 { 0 } else { source.len() });
    }
}

#[test]
fn external_same_revision_ghost_move_updates_tab_columns() {
    let store = SharedEditorStore::default();
    let doc = store.borrow_mut().open_document(
        &format!("{}\tX{}", "a".repeat(512), "b".repeat(2500)),
        SettlementMode::Standalone,
    );
    let key = store.borrow_mut().open_view(doc).unwrap();
    let mut v = EditorView::from_store(store.clone(), key).unwrap();
    v.set_config(EditorViewConfig::default().with(|c| {
        c.word_wrap = false;
        c.horizontal_slice_threshold_bytes = 512;
    }));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.set_ghost_text("中x");
    for (at, spaces) in [(0, 1), (514, 4), (100, 1)] {
        store
            .borrow_mut()
            .set_selection(key, SelectionSet::caret(at))
            .unwrap();
        let f = v.prepare_frame(Rect::new(0., 0., 24000., 80.), &mut cache);
        let tab = f
            .display_map()
            .paragraphs()
            .flat_map(|(_, m, _, _)| m.runs())
            .find(|r| r.kind() == TransformKind::Tab)
            .unwrap();
        assert_eq!(tab.display().len(), spaces);
    }
}

#[test]
fn overridden_clause_never_splits_a_wave_and_tight_rows_contain_every_style() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for tiny in [false, true] {
        let mut v = horizontal("");
        if tiny {
            v.set_config(v.config().clone().with(|c| {
                c.font_size = 4.;
                c.line_height_multiplier = 1.;
            }));
        }
        for style in [Style::Solid, Style::Dotted, Style::Dashed, Style::Wavy] {
            let mut strokes = |overridden| {
                let mut clauses = vec![clause(0, 32, style, true)];
                if overridden {
                    clauses.extend((0..32).map(|i| clause(i, i + 1, Style::Dashed, false)));
                }
                compose(&mut v, &"a".repeat(32), [0, 0], None, clauses);
                let mut list = DrawList::new();
                v.paint(bounds(), 1., &mut cache, &mut list);
                let y = v.snapshot().line_screen_y_range(0).unwrap();
                let ink = v.theme().ime_preedit_underline;
                let quads = list
                    .commands()
                    .iter()
                    .filter_map(|cmd| match cmd {
                        DrawCmd::SdfQuad {
                            bounds,
                            fill,
                            paint,
                            ..
                        } if *fill == ink => {
                            assert!(
                                bounds.y >= y.start && bounds.y + bounds.height <= y.end,
                                "{style:?} {bounds:?} {y:?}"
                            );
                            Some((*bounds, paint.and_then(|id| list.quad_pattern(id))))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(quads.len(), 1);
                (quads, v.shaped_cache_stats().misses)
            };
            assert_eq!(strokes(false), strokes(true));
        }
    }
}

#[test]
fn shifted_source_boundary_inside_a_projected_flag_keeps_its_hint() {
    let mut v = horizontal("🇸🇨🇦🇬");
    v.set_inlay_hints(vec![InlayHint::themed(8, InlayHintKind::Type, "flag")]);
    compose(&mut v, "🇺", [2, 2], None, vec![]);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let f = v.prepare_frame(bounds(), &mut cache);
    let (_, map, _, _) = f.display_map().paragraphs().next().unwrap();
    let hint = map
        .runs()
        .iter()
        .find(|r| r.kind() == TransformKind::Inlay)
        .unwrap();
    assert_eq!(hint.document(), 8..8);
    assert_eq!(&map.text().unwrap()[..hint.display().start], "🇺🇸🇨");
}

#[test]
fn wrapped_bidi_clause_ink_tracks_visual_lines() {
    let mut v = horizontal("");
    v.set_config(v.config().clone().with(|c| c.word_wrap = true));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let text = "abc אבגד xyz ".repeat(5);
    let count = text.encode_utf16().count();
    compose(
        &mut v,
        &text,
        [0, 0],
        None,
        vec![
            clause(4, 8, Style::Dashed, true),
            clause(8, count, Style::Wavy, false),
        ],
    );
    let mut list = DrawList::new();
    v.paint(Rect::new(0., 0., 200., 240.), 1., &mut cache, &mut list);
    let ink = v.theme().ime_preedit_underline;
    let rects = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. } if *fill == ink => Some(*bounds),
            _ => None,
        })
        .collect::<Vec<_>>();
    let (_, _, paragraph, origin) = v.snapshot().display_map().paragraphs().next().unwrap();
    assert!(paragraph.visual_lines().len() > 1);
    for row in paragraph.visual_lines() {
        assert!(rects.iter().any(|r| r.y >= origin[1] + row.y_range.start
            && r.y + r.height <= origin[1] + row.y_range.end + 0.01));
    }
    let rtl = v.bounds_for_range(Utf16Range::new(4, 8)).unwrap().rect();
    assert!(
        rects
            .iter()
            .any(|r| (r.x - rtl.x).abs() < 0.1 && (r.width - rtl.width).abs() < 0.1)
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_composition_lines_and_tight_underlines() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_test::golden::{CpuCapture, GoldenRenderer, GoldenTolerance, RgbaImage};
    let mut renderer = GoldenRenderer::new().unwrap();
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let size = [400, 100];
    let text = "selected  dotted  dashed  wave\nsecond row";
    for font in [14, 4] {
        let mut v = horizontal("fn preview() {\n    \n}");
        v.set_config(v.config().clone().with(|c| {
            c.font_size = font as f32;
            if font == 4 {
                c.line_height_multiplier = 1.;
            }
        }));
        compose(
            &mut v,
            text,
            [4, 4],
            Some(Utf16Range::new(19, 19)),
            vec![
                clause(0, 8, Style::Solid, true),
                clause(10, 16, Style::Dotted, true),
                clause(18, 24, Style::Dashed, true),
                clause(26, text.len(), Style::Wavy, true),
            ],
        );
        let mut list = DrawList::new();
        v.paint(Rect::new(0., 0., 400., 100.), 1., &mut cache, &mut list);
        let mut pixels = vec![0; 400 * 100 * 4];
        let stats = CpuUiRenderer::default()
            .render(
                &list,
                CpuTarget {
                    pixels: &mut pixels,
                    width: size[0],
                    height: size[1],
                    stride: 400 * 4,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: 1.,
                },
                fret_render::DamageRegion::FULL,
                &cache,
            )
            .unwrap();
        let cpu = CpuCapture {
            image: RgbaImage::from_rgba8(size, pixels).unwrap(),
            stats,
        };
        let gpu = renderer
            .capture_draw_list_with_resolver(&list, size, 1., &cache)
            .unwrap();
        if let Some(dir) = std::env::var_os("FRET_IME_ARTIFACT_DIR") {
            let dir = std::path::Path::new(&dir);
            std::fs::create_dir_all(dir).unwrap();
            cpu.image
                .save_png(&dir.join(format!("ime-{font}-cpu.png")))
                .unwrap();
            gpu.image
                .save_png(&dir.join(format!("ime-{font}-metal.png")))
                .unwrap();
        }
        gpu.assert_cpu_parity(
            &format!("ime-{font}"),
            &cpu,
            GoldenTolerance {
                max_channel_delta: 24,
                max_differing_pixels: 400,
            },
        )
        .unwrap();
    }
}

#[path = "composition_edges.rs"]
mod edges;
