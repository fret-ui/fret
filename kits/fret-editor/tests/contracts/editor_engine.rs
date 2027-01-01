use fret_core::{
    NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
    text::{TextLayoutCache, TextStyle},
};
use fret_editor::{
    ChangeDesc, ChangeError, ChangeSet, Decoration, EditorDocument, HistoryConfig,
    HistoryGroupKind, LineCol, LineEnding, LineExtentIndex, RangeSetBuilder, Rope, RopeError,
    SelectionRange, SelectionSet, TextEdit, UndoHistory, ViewportConfig, ViewportProjection,
    ViewportWindow, VirtualLineViewport,
};
use fret_render::Color;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    fn range(&mut self, max: usize) -> usize {
        if max == 0 {
            0
        } else {
            (self.next_u64() as usize) % max
        }
    }
}

/// Reference flat-`String` oracle for strict LF / CR / CRLF line ranges and endings.
fn oracle_lines(text: &str) -> Vec<(usize, usize, usize, LineEnding)> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push((start, i, i + 1, LineEnding::Lf));
                i += 1;
                start = i;
            }
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    lines.push((start, i, i + 2, LineEnding::CrLf));
                    i += 2;
                    start = i;
                } else {
                    lines.push((start, i, i + 1, LineEnding::Cr));
                    i += 1;
                    start = i;
                }
            }
            _ => i += 1,
        }
    }
    lines.push((start, bytes.len(), bytes.len(), LineEnding::None));
    lines
}

fn oracle_byte_to_line_col(text: &str, byte: usize) -> LineCol {
    let bytes = text.as_bytes();
    let effective =
        if byte > 0 && byte < bytes.len() && bytes[byte - 1] == b'\r' && bytes[byte] == b'\n' {
            byte - 1
        } else {
            byte
        };
    let lines = oracle_lines(text);
    for (idx, &(start, _content_end, full_end, _)) in lines.iter().enumerate() {
        let is_last = idx + 1 == lines.len();
        if effective < full_end || (is_last && effective == full_end) {
            let col = text[start..effective].chars().count();
            return LineCol::new(idx, col);
        }
    }
    LineCol::new(lines.len() - 1, 0)
}

#[test]
fn rope_strict_lf_cr_crlf_line_semantics_and_utf16_conversions() {
    // Empty rope
    let empty = Rope::new();
    assert!(empty.is_empty());
    assert_eq!(empty.len_bytes(), 0);
    assert_eq!(empty.len_chars(), 0);
    assert_eq!(empty.len_utf16(), 0);
    assert_eq!(empty.line_count(), 1);
    assert_eq!(empty.line_range(0), Some(0..0));
    assert_eq!(empty.line_content_range(0), Some(0..0));
    assert_eq!(empty.line_ending(0), Some(LineEnding::None));
    assert_eq!(empty.line_text(0).as_deref(), Some(""));
    assert_eq!(empty.byte_to_line_col(0), Ok(LineCol::new(0, 0)));
    assert_eq!(empty.line_col_to_byte(0, 5), Ok(0));

    // Mixed LF, CR, CRLF, consecutive CR+CRLF, CJK, and emoji
    let sample = "a\nb\rc\r\n汉字🦀\r\r\n";
    let rope = Rope::from_text(sample);
    assert_eq!(rope, sample);
    assert_eq!(rope.len_bytes(), sample.len());
    assert_eq!(rope.len_chars(), sample.chars().count());
    assert_eq!(rope.len_utf16(), sample.encode_utf16().count());

    let expected = oracle_lines(sample);
    assert_eq!(rope.line_count(), expected.len());
    for (line, &(start, content_end, full_end, ending)) in expected.iter().enumerate() {
        assert_eq!(rope.line_range(line), Some(start..full_end), "line {line}");
        assert_eq!(
            rope.line_content_range(line),
            Some(start..content_end),
            "line {line}"
        );
        assert_eq!(rope.line_ending(line), Some(ending), "line {line}");
        assert_eq!(
            rope.line_text(line).as_deref(),
            Some(&sample[start..content_end]),
            "line {line}"
        );
        assert_eq!(
            rope.line_text_with_ending(line).as_deref(),
            Some(&sample[start..full_end]),
            "line {line}"
        );
    }

    // Mid-CRLF byte offset snaps to line 2 content end without leaking onto line 3!
    let crlf_mid = sample.find("\r\n").unwrap() + 1;
    assert!(!rope.is_valid_cursor_boundary(crlf_mid));
    assert_eq!(rope.snap_boundary_floor(crlf_mid), crlf_mid - 1);
    assert_eq!(rope.snap_boundary_ceil(crlf_mid), crlf_mid + 1);
    assert_eq!(rope.byte_to_line(crlf_mid), 2);
    assert_eq!(rope.byte_to_line_col(crlf_mid), Ok(LineCol::new(2, 1)));

    // UTF-16 conversions and surrogate-pair rejection on 🦀 (2 UTF-16 units)
    let crab_byte = sample.find('🦀').unwrap();
    let crab_u16 = sample[..crab_byte].encode_utf16().count();
    assert_eq!(rope.byte_to_utf16(crab_byte), Ok(crab_u16));
    assert_eq!(rope.utf16_to_byte(crab_u16), Ok(crab_byte));
    assert_eq!(
        rope.utf16_to_byte(crab_u16 + 1),
        Err(RopeError::InvalidUtf16Boundary {
            offset: crab_u16 + 1
        })
    );
    assert_eq!(rope.utf16_to_byte(crab_u16 + 2), Ok(crab_byte + 4));
    assert_eq!(
        rope.byte_to_utf16(crab_byte + 1),
        Err(RopeError::InvalidUtf8Boundary {
            offset: crab_byte + 1
        })
    );

    // Column clamping stays inside line content (never crosses onto next line or splits CRLF)
    let line2_end = expected[2].1;
    assert_eq!(rope.line_col_to_byte(2, 999), Ok(line2_end));
    assert_eq!(
        rope.line_col_to_byte(expected.len(), 0),
        Err(RopeError::LineOutOfBounds {
            line: expected.len(),
            line_count: expected.len()
        })
    );
}

#[test]
fn rope_never_splits_crlf_across_leaf_seams_on_construct_insert_or_delete() {
    // Force leaf boundary right at 767..769 and 1023..1025 with `\r\n` straddling the target split!
    for prefix_len in [766usize, 767, 768, 1022, 1023, 1024] {
        let mut s = "a".repeat(prefix_len);
        s.push_str("\r\n");
        s.push_str(&"b".repeat(1200));
        let mut rope = Rope::from_text(&s);
        assert_eq!(rope, s);
        assert_eq!(rope.line_count(), 2, "prefix_len={prefix_len}");
        assert_eq!(rope.line_ending(0), Some(LineEnding::CrLf));

        // Now delete `\r` alone (CRLF -> LF): line count stays 2, ending becomes LF!
        let inv_r = rope.replace_range(prefix_len..prefix_len + 1, "").unwrap();
        assert_eq!(rope.line_count(), 2);
        assert_eq!(rope.line_ending(0), Some(LineEnding::Lf));
        // Undo restores CRLF!
        rope.apply_change_set(&inv_r).unwrap();
        assert_eq!(rope, s);
        assert_eq!(rope.line_count(), 2);
        assert_eq!(rope.line_ending(0), Some(LineEnding::CrLf));

        // Now insert `"x"` between `\r` and `\n` -> becomes CR + "x" + LF = 3 lines!
        let inv_x = rope
            .replace_range(prefix_len + 1..prefix_len + 1, "x")
            .unwrap();
        assert_eq!(rope.line_count(), 3);
        assert_eq!(rope.line_ending(0), Some(LineEnding::Cr));
        assert_eq!(rope.line_text(1).as_deref(), Some("x"));
        assert_eq!(rope.line_ending(1), Some(LineEnding::Lf));

        // Delete `"x"` so `\r` and `\n` collide across the edit seam -> fuses back into 1 CRLF (2 lines)!
        rope.apply_change_set(&inv_x).unwrap();
        assert_eq!(rope, s);
        assert_eq!(rope.line_count(), 2);
        assert_eq!(rope.line_ending(0), Some(LineEnding::CrLf));
    }
}

#[test]
fn rope_randomized_oracle_fuzz_across_lf_cr_crlf_cjk_emoji_and_decorations() {
    let alphabet = [
        "a",
        "bc",
        " ",
        "\n",
        "\r",
        "\r\n",
        "中",
        "颜色",
        "🦀",
        "😀",
        "e\u{0301}",
        "\r\n\r\n",
        "let x = 42;\r\n",
    ];
    let mut rng = Rng(0x89_C0DE_F00D_u64);

    // Seed with a multi-leaf document (~4 KiB) to exercise internal B-tree nodes from step 0.
    let mut oracle = String::new();
    for _ in 0..450 {
        oracle.push_str(alphabet[rng.range(alphabet.len())]);
    }
    let mut rope = Rope::from_text(&oracle);

    // Attach decorations across the document to verify automatic ChangeDesc mapping.
    let mut dec_builder = RangeSetBuilder::new();
    for i in (0..oracle.len().saturating_sub(12)).step_by(37) {
        let from = oracle.floor_char_boundary(i);
        let to = oracle.ceil_char_boundary((from + 8).min(oracle.len()));
        if from < to {
            dec_builder.add(
                from,
                to,
                Decoration::syntax(fret_editor::palette_color(Color::WHITE)),
            );
        }
    }
    let mut decorations = [dec_builder.build()];
    let mut oracle_dec = decorations[0].clone();

    for round in 0..350 {
        // Generate 1..=4 disjoint valid UTF-8 edits per ChangeSet.
        let edit_count = 1 + rng.range(4);
        let mut boundaries = Vec::with_capacity(edit_count * 2);
        for _ in 0..edit_count * 2 {
            let raw = rng.range(oracle.len() + 1);
            boundaries.push(oracle.floor_char_boundary(raw));
        }
        boundaries.sort_unstable();

        let mut inserted_strings = Vec::with_capacity(edit_count);
        for _ in 0..edit_count {
            let pieces = rng.range(4);
            let mut s = String::new();
            for _ in 0..pieces {
                s.push_str(alphabet[rng.range(alphabet.len())]);
            }
            inserted_strings.push(s);
        }

        let mut edits = Vec::with_capacity(edit_count);
        for (pair, ins) in boundaries.as_chunks::<2>().0.iter().zip(&inserted_strings) {
            edits.push(TextEdit::replace(pair[0], pair[1], ins.as_str()));
        }
        let changes = ChangeSet::from_edits(oracle.len(), edits).unwrap();

        let prev_oracle = oracle.clone();
        let prev_rope = rope.clone();
        let next_oracle = changes.apply(&oracle).unwrap();

        let inverse = rope
            .apply_change_set_with_decorations(&changes, &mut decorations)
            .unwrap();
        oracle_dec = oracle_dec.map(changes.desc());
        oracle = next_oracle;

        assert_eq!(rope, oracle, "content mismatch on round {round}");
        assert_eq!(rope.len_bytes(), oracle.len());
        assert_eq!(rope.len_chars(), oracle.chars().count());
        assert_eq!(rope.len_utf16(), oracle.encode_utf16().count());
        assert_eq!(decorations[0], oracle_dec);

        // Verify exact line table and sample conversions against oracle.
        let lines = oracle_lines(&oracle);
        assert_eq!(rope.line_count(), lines.len(), "line count round {round}");

        let check_line = rng.range(lines.len());
        let (ls, lce, lfe, lend) = lines[check_line];
        assert_eq!(rope.line_range(check_line), Some(ls..lfe));
        assert_eq!(rope.line_content_range(check_line), Some(ls..lce));
        assert_eq!(rope.line_ending(check_line), Some(lend));
        assert_eq!(
            rope.line_text(check_line).as_deref(),
            Some(&oracle[ls..lce])
        );

        // Sample byte_to_line_col, line_col_to_byte, utf16, and RopeSlice.
        let sample_byte = oracle.floor_char_boundary(rng.range(oracle.len() + 1));
        let expected_lc = oracle_byte_to_line_col(&oracle, sample_byte);
        assert_eq!(rope.byte_to_line_col(sample_byte), Ok(expected_lc));
        let round_trip = rope
            .line_col_to_byte(expected_lc.line, expected_lc.col)
            .unwrap();
        let expected_byte = if sample_byte > 0
            && sample_byte < oracle.len()
            && oracle.as_bytes()[sample_byte - 1] == b'\r'
            && oracle.as_bytes()[sample_byte] == b'\n'
        {
            sample_byte - 1
        } else {
            sample_byte
        };
        assert_eq!(round_trip, expected_byte);

        let expected_u16 = oracle[..sample_byte].encode_utf16().count();
        assert_eq!(rope.byte_to_utf16(sample_byte), Ok(expected_u16));
        assert_eq!(rope.utf16_to_byte(expected_u16), Ok(sample_byte));

        let end_byte = oracle.ceil_char_boundary((sample_byte + rng.range(600)).min(oracle.len()));
        let slice = rope.slice(sample_byte..end_byte).unwrap();
        assert_eq!(slice, &oracle[sample_byte..end_byte]);

        // Verify exact inverse round-trip on every 10th round.
        if round % 10 == 0 {
            let mut copy = rope.clone();
            copy.apply_change_set(&inverse).unwrap();
            assert_eq!(copy, prev_oracle);
            assert_eq!(copy, prev_rope);
        }
    }

    // Invalid UTF-8 boundary edit leaves Rope untouched (exception safety).
    let mut safe_rope = Rope::from_text("颜色🦀");
    let bad = ChangeSet::from_edits(safe_rope.len_bytes(), [TextEdit::delete(1, 3)]).unwrap();
    assert_eq!(
        safe_rope.apply_change_set(&bad),
        Err(ChangeError::InvalidUtf8Boundary { offset: 1 })
    );
    assert_eq!(safe_rope, "颜色🦀");
}

#[test]
fn grouped_undo_redo_coalescing_breaks_and_exact_multi_cursor_selection_restore() {
    let mut doc = configured_view(
        "hello world\r\nhello rust",
        HistoryConfig::default().with(|c| c.merge_window_ms = 500),
    );
    let mut dec_builder = RangeSetBuilder::new();
    dec_builder.add(
        0,
        5,
        Decoration::syntax(fret_editor::palette_color(Color::WHITE)),
    );
    doc.set_diagnostics(dec_builder.build(), vec![]);

    // Set inverted multi-cursor selection with distinct `goal_x` values.
    let initial_sel = SelectionSet::from_ranges(
        [
            SelectionRange::new(5, 0).with_goal_x(Some(3.5)),
            SelectionRange::new(18, 13).with_goal_x(Some(7.25)),
        ],
        1,
        doc.rope(),
    );
    assert!(initial_sel.ranges()[0].is_reversed());
    assert!(initial_sel.ranges()[1].is_reversed());
    doc.set_selection(initial_sel.clone());

    // Typing 'f', 'o', 'o' within 500ms window coalesces into ONE undo group!
    doc.insert_text("f", fret_core::text::BeforeInputKind::InsertText, 100)
        .unwrap();
    doc.insert_text("o", fret_core::text::BeforeInputKind::InsertText, 250)
        .unwrap();
    doc.insert_text("o", fret_core::text::BeforeInputKind::InsertText, 400)
        .unwrap();
    assert_eq!(doc.rope(), "foo world\r\nfoo rust");
    assert_eq!(doc.document().unwrap().history().undo_depth(), 1);

    // Typing after merge window expires starts a SECOND undo group.
    doc.insert_text("!", fret_core::text::BeforeInputKind::InsertText, 1200)
        .unwrap();
    assert_eq!(doc.rope(), "foo! world\r\nfoo! rust");
    assert_eq!(doc.document().unwrap().history().undo_depth(), 2);

    // Explicit `break_history_group()` forces a THIRD undo group even within 10ms.
    doc.mark_saved();
    doc.insert_text("?", fret_core::text::BeforeInputKind::InsertText, 1210)
        .unwrap();
    assert_eq!(doc.rope(), "foo!? world\r\nfoo!? rust");
    assert_eq!(doc.document().unwrap().history().undo_depth(), 3);

    // Newline breaks coalescing immediately.
    doc.insert_text("\n", fret_core::text::BeforeInputKind::InsertText, 1220)
        .unwrap();
    doc.insert_text("a", fret_core::text::BeforeInputKind::InsertText, 1230)
        .unwrap();
    assert_eq!(doc.document().unwrap().history().undo_depth(), 5);

    // Paste is isolated (never coalesces with prior 'a').
    doc.paste("XY", 1240).unwrap();
    assert_eq!(doc.document().unwrap().history().undo_depth(), 6);

    // Step all the way back to initial state and verify exact inverted multi-cursor & goal_x restore!
    for _ in 0..6 {
        assert!(doc.undo().unwrap());
    }
    assert!(!doc.undo().unwrap());
    assert_eq!(doc.rope(), "hello world\r\nhello rust");
    assert_eq!(doc.selection(), &initial_sel);
    assert_eq!(doc.selection().primary_index(), 1);
    assert!(doc.selection().ranges()[0].is_reversed());
    assert_eq!(doc.selection().ranges()[0].goal_x, Some(3.5));
    assert_eq!(doc.selection().ranges()[1].goal_x, Some(7.25));

    // Redo first coalesced group restores `"foo world\r\nfoo rust"` in one step!
    assert!(doc.redo().unwrap());
    assert_eq!(doc.rope(), "foo world\r\nfoo rust");
    assert_eq!(
        doc.selection().ranges(),
        &[SelectionRange::caret(3), SelectionRange::caret(14)]
    );

    // Standalone `UndoHistory` also rejects cursor jumps from coalescing.
    let mut rope = Rope::from_text("abcdef");
    let mut hist =
        UndoHistory::with_config(HistoryConfig::default().with(|c| c.merge_window_ms = 1000));
    let s0 = SelectionSet::caret(1);
    let (c1, sel1) = s0.build_insert_text(&rope, "X").unwrap().into_parts();
    let inv1 = rope.apply_change_set(&c1).unwrap();
    hist.record(&c1, inv1, s0, sel1, 10, HistoryGroupKind::Typing);

    // Jump cursor to byte 5 -> breaks coalescing even at t = 20ms!
    let s_jump = SelectionSet::caret(5);
    let (c2, sel2) = s_jump.build_insert_text(&rope, "Y").unwrap().into_parts();
    let inv2 = rope.apply_change_set(&c2).unwrap();
    hist.record(&c2, inv2, s_jump, sel2, 20, HistoryGroupKind::Typing);
    assert_eq!(hist.undo_depth(), 2);
}

#[test]
fn multi_cursor_operations_normalization_inline_zero_alloc_and_clipboard_distribution() {
    // 1. Inline 4-cursor storage allocates 0 B for 1..=4 cursors.
    let allocs = allocation_counter::measure(|| {
        let s = SelectionSet::single(SelectionRange::new(0, 3).with_goal_x(Some(2.0)));
        let cloned = s.clone();
        assert_eq!(cloned.len(), 1);
        assert_eq!(cloned.primary().anchor, 0);
    });
    assert_eq!(allocs.bytes_total, 0);

    // 2. Overlap merging preserves primary direction & goal_x; touching selections stay distinct!
    let rope_touch = Rope::from_text("foofoo\r\nbar");
    let merged = SelectionSet::from_ranges(
        [
            SelectionRange::new(0, 3),
            SelectionRange::new(5, 2).with_goal_x(Some(4.0)), // primary, reversed, overlaps 0..3
            SelectionRange::caret(7), // inside `\r\n` (byte 6 is `\r`, byte 7 is `\n`) -> snaps to 6!
        ],
        1,
        &rope_touch,
    );
    assert_eq!(merged.len(), 2);
    assert_eq!(merged.primary_index(), 0);
    assert_eq!(
        merged.ranges()[0],
        SelectionRange::new(5, 0).with_goal_x(Some(4.0))
    );
    assert_eq!(merged.ranges()[1], SelectionRange::caret(6));

    // Touching selections `[0..3)` and `[3..6)` stay distinct on `"foofoo"`.
    let touching = SelectionSet::from_ranges(
        [SelectionRange::new(0, 3), SelectionRange::new(3, 6)],
        0,
        &rope_touch,
    );
    assert_eq!(touching.len(), 2);
    let mut r_touch = rope_touch.clone();
    let (touch_changes, touch_sel) = touching
        .build_insert_text(&r_touch, "X")
        .unwrap()
        .into_parts();
    r_touch.apply_change_set(&touch_changes).unwrap();
    assert_eq!(r_touch, "XX\r\nbar");
    assert_eq!(
        touch_sel.ranges(),
        &[SelectionRange::caret(1), SelectionRange::caret(2)]
    );

    // 3. `add_cursor_above` / `add_cursor_below` preserve `goal_x` across a short empty line!
    let lines_rope = Rope::from_text("0123456789\r\n\r\nabcdefghij");
    let bottom_sel = SelectionSet::caret(lines_rope.line_col_to_byte(2, 7).unwrap());
    let up1 = bottom_sel.add_cursor_above(&lines_rope);
    assert_eq!(up1.len(), 2);
    assert_eq!(up1.ranges()[0].goal_x, Some(7.0)); // clamped to empty line 1 col 0, keeps goal_x=7!
    assert_eq!(
        lines_rope.byte_to_line_col(up1.ranges()[0].head).unwrap(),
        LineCol::new(1, 0)
    );
    let up2 = up1.add_cursor_above(&lines_rope);
    assert_eq!(up2.len(), 3);
    assert_eq!(
        lines_rope.byte_to_line_col(up2.ranges()[0].head).unwrap(),
        LineCol::new(0, 7)
    );
    assert_eq!(up2.ranges()[0].goal_x, Some(7.0));

    // 4. `select_next_occurrence` (Ctrl+D): collapsed word seeding + wrap + `select_all_occurrences`
    let code = Rope::from_text("foo = 1;\nbar = foo;\nfoo = foo + 2;");
    // Place caret in the middle of the second `foo` (line 1).
    let second_foo = code.find_from("foo", 5).unwrap();
    let s = SelectionSet::caret(second_foo.start + 1);
    let s1 = s.select_next_occurrence(&code); // seeds `foo` at line 1
    assert_eq!(s1.len(), 1);
    assert_eq!(s1.primary().range(), second_foo);
    let s2 = s1.select_next_occurrence(&code); // line 2 first `foo`
    assert_eq!(s2.len(), 2);
    let s3 = s2.select_next_occurrence(&code); // line 2 second `foo`
    assert_eq!(s3.len(), 3);
    let s4 = s3.select_next_occurrence(&code); // wraps around to line 0 `foo`!
    assert_eq!(s4.len(), 4);
    assert_eq!(s4.ranges()[0].range(), 0..3);
    let s5 = s4.select_next_occurrence(&code); // all selected -> no-op
    assert_eq!(s5, s4);

    let all = SelectionSet::caret(1).select_all_occurrences(&code);
    assert_eq!(all.len(), 4);

    // 5. Multi-line clipboard distribution vs full-text paste
    let mut doc = EditorDocument::from_text("a\nb\nc");
    doc.set_selection(SelectionSet::caret(1));
    doc.set_selection(doc.selection().add_cursor_below(doc.rope()));
    doc.set_selection(doc.selection().add_cursor_below(doc.rope()));
    assert_eq!(doc.selection().len(), 3);
    // 3 lines for 3 cursors -> distribute 1 line per cursor (supporting mixed CRLF/LF)!
    doc.apply_edit(
        doc.selection()
            .build_paste(doc.rope(), "1\r\n2\n3")
            .unwrap(),
        10,
    )
    .unwrap();
    assert_eq!(doc.rope(), "a1\nb2\nc3");
    // 2 lines for 3 cursors -> insert full clipboard at every cursor!
    doc.apply_edit(doc.selection().build_paste(doc.rope(), "x\ny").unwrap(), 20)
        .unwrap();
    assert_eq!(doc.rope(), "a1x\ny\nb2x\ny\nc3x\ny");

    // 6. Parallel backspace (atomic CRLF & grapheme), delete_forward, indent & outdent
    let mut ed = EditorDocument::from_text("alpha\r\nbeta\r\ngamma");
    let l1_start = ed.rope().line_start_byte(1).unwrap();
    let l2_start = ed.rope().line_start_byte(2).unwrap();
    ed.set_selection(SelectionSet::from_ranges(
        [
            SelectionRange::caret(l1_start),
            SelectionRange::caret(l2_start),
        ],
        0,
        ed.rope(),
    ));
    // Backspace right after `\r\n` removes BOTH bytes atomically at both cursors!
    ed.apply_edit(ed.selection().build_backspace(ed.rope()).unwrap(), 100)
        .unwrap();
    assert_eq!(ed.rope(), "alphabetagamma");
    assert_eq!(ed.rope().line_count(), 1);

    // Indent & outdent deduplicate multiple cursors on the same line.
    let mut ind = EditorDocument::from_text("line0\nline1\nline2");
    ind.set_selection(SelectionSet::from_ranges(
        [
            SelectionRange::caret(1),
            SelectionRange::caret(4),  // same line 0!
            SelectionRange::caret(13), // line 2
        ],
        0,
        ind.rope(),
    ));
    ind.apply_edit(ind.selection().build_indent(ind.rope(), "  ").unwrap(), 200)
        .unwrap();
    assert_eq!(ind.rope(), "  line0\nline1\n  line2");
    ind.apply_edit(ind.selection().build_outdent(ind.rope(), 2).unwrap(), 300)
        .unwrap();
    assert_eq!(ind.rope(), "line0\nline1\nline2");

    // Forward delete at `\r\n` removes CRLF atomically.
    let mut fwd = EditorDocument::from_text("hi\r\nthere");
    fwd.set_selection(SelectionSet::caret(2));
    fwd.apply_edit(
        fwd.selection().build_delete_forward(fwd.rope()).unwrap(),
        400,
    )
    .unwrap();
    assert_eq!(fwd.rope(), "hithere");
}

#[test]
fn virtual_viewport_200k_lines_continuous_scroll_allocates_zero_bytes_steady_state() {
    const TOTAL_LINES: usize = 200_000;

    // Build a 200,000-line document (~7.4 MB) with mixed LF / CRLF endings.
    let mut raw = String::with_capacity(TOTAL_LINES * 40);
    let mut dec_builder = RangeSetBuilder::with_capacity(TOTAL_LINES / 20);
    for line in 0..TOTAL_LINES {
        let start = raw.len();
        let ending = if line % 2 == 0 { "\n" } else { "\r\n" };
        raw.push_str("fn line_");
        // Fast zero-fmt digit push keeps test setup super fast.
        let mut num = line;
        let mut digits = [b'0'; 6];
        for slot in digits.iter_mut().rev() {
            *slot = b'0' + (num % 10) as u8;
            num /= 10;
        }
        raw.push_str(std::str::from_utf8(&digits).unwrap());
        raw.push_str("() { let v = 42; }");
        raw.push_str(ending);

        if line % 20 == 0 {
            dec_builder.add(
                start,
                start + 2,
                Decoration::syntax(fret_editor::palette_color(Color::WHITE)),
            );
            dec_builder.add_point(start, fret_editor::line_highlight(Color::BLACK));
        }
    }
    let rope = Rope::from_text(&raw);
    drop(raw);
    assert_eq!(rope.line_count(), TOTAL_LINES + 1);

    let decorations = [dec_builder.build()];
    let c0 = rope.line_start_byte(10).unwrap() + 3;
    let c1 = rope.line_start_byte(50_000).unwrap() + 3;
    let c2 = rope.line_start_byte(120_000).unwrap() + 3;
    let c3 = rope.line_start_byte(199_990).unwrap() + 3;
    let selection = SelectionSet::from_ranges(
        [
            SelectionRange::new(c0, c0 + 5),
            SelectionRange::caret(c1),
            SelectionRange::new(c2 + 6, c2),
            SelectionRange::caret(c3),
        ],
        2,
        &rope,
    );

    let mut viewport = VirtualLineViewport::new(ViewportConfig::default().with(|c| {
        c.default_line_height = 20.0;
        c.overscan_lines = 4;
    }));
    // Warm up slot pool & overlay capacities once (no manual prewarm required, natural warmup works!).
    viewport.prewarm(48, 64, 64);
    for warm_y in [
        0.0_f64,
        200.0,
        20.0 * 50_000.0,
        20.0 * 120_000.0,
        20.0 * 199_970.0,
    ] {
        viewport.project(&rope, 1, warm_y, 600.0, &decorations, &selection);
    }

    // Verify exact projection correctness at line 120,000 before timing/measuring allocations.
    viewport.project(&rope, 1, 20.0 * 120_000.0, 600.0, &decorations, &selection);
    assert_eq!(viewport.visible_lines(), 120_000..120_030);
    assert_eq!(viewport.window_lines(), 119_996..120_034);
    assert_eq!(
        viewport.slot_for_line(120_000).unwrap().text(),
        "fn line_120000() { let v = 42; }"
    );
    assert_eq!(viewport.carets().len(), 1);
    assert_eq!(viewport.carets()[0].line_index, 120_000);
    assert!(viewport.carets()[0].is_primary);
    assert_eq!(viewport.selection_spans().len(), 1);
    assert_eq!(viewport.selection_spans()[0].local_range, 3..9);
    assert!(!viewport.marks().is_empty());
    assert!(!viewport.line_decorations().is_empty());

    // STEADY-STATE PROOF: Continuous line-by-line, page-by-page, backward, and 100k-line thumb
    // jumps across a 200,000-line Rope allocate STRICTLY 0 B on the heap!
    let info = allocation_counter::measure(|| {
        // 1. Continuous line-by-line scrolling forward (60 frames)
        for step in 0..60 {
            let y = (1000 + step) as f64 * 20.0;
            viewport.project(&rope, 1, y, 600.0, &decorations, &selection);
            assert_eq!(viewport.visible_lines().start, 1000 + step);
        }
        // 2. Continuous page scrolling backward (40 frames)
        for step in 0..40 {
            let line = 100_000 - step * 15;
            viewport.project(
                &rope,
                1,
                line as f64 * 20.0,
                600.0,
                &decorations,
                &selection,
            );
            assert_eq!(viewport.visible_lines().start, line);
        }
        // 3. Arbitrary 100k-line thumb jumps across the 200,000-line document
        for target_line in [0usize, 50_000, 199_970, 10, 120_000, 175_432, 0] {
            viewport.project(
                &rope,
                1,
                target_line as f64 * 20.0,
                600.0,
                &decorations,
                &selection,
            );
            assert_eq!(viewport.visible_lines().start, target_line);
        }
    });
    assert_eq!(
        (info.count_total, info.bytes_total),
        (0, 0),
        "steady-state 200k-line Rope scrolling must incur 0 B heap allocations, got {info:?}"
    );
}

#[test]
fn line_extent_index_variable_heights_and_rope_tree_projection_zero_alloc() {
    // 1. Variable-height LineExtentIndex accuracy
    let mut extents = LineExtentIndex::new(20.0);
    extents.set_line_height(2, 60.0); // +40px wrapped line
    extents.set_line_height(5, 40.0); // +20px wrapped line
    assert_eq!(extents.line_offset(0), 0.0);
    assert_eq!(extents.line_offset(2), 40.0);
    assert_eq!(extents.line_offset(3), 100.0);
    assert_eq!(extents.line_offset(5), 140.0);
    assert_eq!(extents.line_offset(6), 180.0);
    assert_eq!(extents.line_at_offset(39.0, 10), 1);
    assert_eq!(extents.line_at_offset(40.0, 10), 2);
    assert_eq!(extents.line_at_offset(99.0, 10), 2);
    assert_eq!(extents.line_at_offset(100.0, 10), 3);
    assert_eq!(extents.line_at_offset(179.0, 10), 5);
    assert_eq!(extents.line_at_offset(180.0, 10), 6);

    // 2. Plan 85 `ViewportProjection::project_rope_lines` bridges Rope -> UiTree with 0 B steady-state!
    let mut raw = String::new();
    let mut builder = RangeSetBuilder::new();
    for line in 0..300 {
        let start = raw.len();
        raw.push_str(&format!("let x_{line:03} = {line};\r\n"));
        builder.add(
            start,
            start + 3,
            Decoration::syntax(fret_editor::palette_color(Color::WHITE)),
        );
        if line % 10 == 0 {
            builder.add_point(start, fret_editor::line_highlight(Color::BLACK));
        }
    }
    let rope = Rope::from_text(&raw);
    let set = builder.build();

    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Text(raw.as_str().into()), NodeStyle::default());
    tree.node_mut(node)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|ts| {
            ts.font_size = Length::Px(13.0);
        })))
        .unwrap();
    let mut text_cache = TextLayoutCache::with_bundled_fonts();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([640.0, 480.0])).with_text(&mut text_cache, 1.0),
    );

    let mut projector = ViewportProjection::new();
    for win in [0..30, 10..40, 0..30] {
        projector.project_rope_lines(&mut tree, node, &rope, &[&set], win);
    }

    let info = allocation_counter::measure(|| {
        for step in 0..25 {
            let start = step * 5;
            projector.project_rope_lines(&mut tree, node, &rope, &[&set], start..start + 25);
        }
    });
    assert_eq!(
        (info.count_total, info.bytes_total),
        (0, 0),
        "ViewportProjection::project_rope_lines must allocate 0 B steady-state, got {info:?}"
    );
    // Verify `ChangeDesc` direct usage compiles cleanly.
    let _ = ChangeDesc::empty(rope.len_bytes());
}

#[test]
fn undo_history_enforces_dual_stack_depth_and_byte_budgets_on_record_undo_redo_and_set_config() {
    // P1-3: Enforce `max_depth` and `max_bytes` across BOTH undo_stack and redo_stack after
    // `record`, `undo`, `redo`, AND `set_config`, preserving chain continuity!
    let mut rope = Rope::from_text("seed:");
    let mut hist = UndoHistory::with_config(HistoryConfig::default().with(|c| {
        c.max_depth = 6;
        c.max_bytes = 64 * 1024;
        c.merge_window_ms = 0; // force separate entries
    }));

    for i in 0..8 {
        let sel = SelectionSet::caret(rope.len_bytes());
        let payload = format!("[{i}:payload]");
        let (cs, after) = sel.build_insert_text(&rope, &payload).unwrap().into_parts();
        let inv = rope.apply_change_set(&cs).unwrap();
        hist.record(
            &cs,
            inv,
            sel,
            after,
            (i as u64 + 1) * 100,
            HistoryGroupKind::Isolated,
        );
        assert!(hist.undo_depth() + hist.redo_depth() <= 6);
    }
    assert_eq!(hist.undo_depth(), 6);
    assert_eq!(hist.redo_depth(), 0);

    // Undo 3 steps: both stacks share total depth budget <= 6.
    for _ in 0..3 {
        assert!(hist.undo(&mut rope).unwrap().is_some());
        assert!(hist.undo_depth() + hist.redo_depth() <= 6);
    }
    assert_eq!(hist.undo_depth(), 3);
    assert_eq!(hist.redo_depth(), 3);

    // Tightening `max_depth` via `set_config` trims oldest entries across BOTH stacks!
    hist.set_config(HistoryConfig::default().with(|c| {
        c.max_depth = 3;
        c.max_bytes = 64 * 1024;
        c.merge_window_ms = 0;
    }));
    assert!(hist.undo_depth() + hist.redo_depth() <= 3);

    // Remaining undo/redo chain applies cleanly end-to-end without mismatch!
    let mut steps = 0usize;
    while hist.undo(&mut rope).unwrap().is_some() {
        steps += 1;
        assert!(hist.undo_depth() + hist.redo_depth() <= 3);
    }
    for _ in 0..steps {
        assert!(hist.redo(&mut rope).unwrap().is_some());
        assert!(hist.undo_depth() + hist.redo_depth() <= 3);
    }

    // Tightening `max_bytes` via `set_config` and during `undo`/`redo` bounds `total_bytes()`.
    let mut big_rope = Rope::from_text("base");
    let mut byte_hist = UndoHistory::with_config(HistoryConfig::default().with(|c| {
        c.max_depth = 32;
        c.max_bytes = 2_000;
        c.merge_window_ms = 0;
    }));
    let chunk = "X".repeat(600);
    for i in 0..5 {
        let sel = SelectionSet::caret(big_rope.len_bytes());
        let (cs, after) = sel
            .build_insert_text(&big_rope, &chunk)
            .unwrap()
            .into_parts();
        let inv = big_rope.apply_change_set(&cs).unwrap();
        byte_hist.record(
            &cs,
            inv,
            sel,
            after,
            (i as u64 + 1) * 100,
            HistoryGroupKind::Isolated,
        );
        assert!(
            byte_hist.total_bytes() <= 2_000
                || byte_hist.undo_depth() + byte_hist.redo_depth() == 1
        );
    }
    // Undo turns a small delete inverse into a 600B re-insert redo entry -> budget enforced!
    while byte_hist.undo(&mut big_rope).unwrap().is_some() {
        assert!(
            byte_hist.total_bytes() <= 2_000
                || byte_hist.undo_depth() + byte_hist.redo_depth() == 1
        );
    }
    // Redo enforces byte budget too.
    while byte_hist.redo(&mut big_rope).unwrap().is_some() {
        assert!(
            byte_hist.total_bytes() <= 2_000
                || byte_hist.undo_depth() + byte_hist.redo_depth() == 1
        );
    }
}

#[test]
fn multi_cursor_backspace_and_delete_forward_handle_long_graphemes_over_64_bytes() {
    // P1-4: Grapheme clusters > 64 bytes (`e` + 33 combining marks = 67 B), long ZWJ emoji
    // sequences (> 64 B), and long regional indicator flag runs delete atomically!
    let mut long_combining = String::from("e");
    for _ in 0..33 {
        long_combining.push('\u{0301}');
    }
    assert_eq!(long_combining.len(), 67);

    let mut doc = EditorDocument::from_text(&format!("A{long_combining}B"));
    doc.set_selection(SelectionSet::caret(1 + long_combining.len()));
    doc.apply_edit(doc.selection().build_backspace(doc.rope()).unwrap(), 10)
        .unwrap();
    assert_eq!(doc.rope(), "AB");

    let mut doc_fwd = EditorDocument::from_text(&format!("A{long_combining}B"));
    doc_fwd.set_selection(SelectionSet::caret(1));
    doc_fwd
        .apply_edit(
            doc_fwd
                .selection()
                .build_delete_forward(doc_fwd.rope())
                .unwrap(),
            10,
        )
        .unwrap();
    assert_eq!(doc_fwd.rope(), "AB");

    // Long ZWJ emoji sequence (> 64 bytes): 10 emoji joined by ZWJ = 40 + 27 = 67+ bytes!
    let mut long_zwj = String::from("👩");
    for _ in 0..10 {
        long_zwj.push('\u{200D}');
        long_zwj.push('👩');
    }
    assert!(long_zwj.len() > 64);

    let mut doc_zwj = EditorDocument::from_text(&format!("X{long_zwj}Y"));
    doc_zwj.set_selection(SelectionSet::caret(1 + long_zwj.len()));
    doc_zwj
        .apply_edit(
            doc_zwj.selection().build_backspace(doc_zwj.rope()).unwrap(),
            10,
        )
        .unwrap();
    assert_eq!(doc_zwj.rope(), "XY");

    let mut doc_zwj_fwd = EditorDocument::from_text(&format!("X{long_zwj}Y"));
    doc_zwj_fwd.set_selection(SelectionSet::caret(1));
    doc_zwj_fwd
        .apply_edit(
            doc_zwj_fwd
                .selection()
                .build_delete_forward(doc_zwj_fwd.rope())
                .unwrap(),
            10,
        )
        .unwrap();
    assert_eq!(doc_zwj_fwd.rope(), "XY");

    // Long regional indicator run (25 flag pairs = 200 bytes): backspace deletes strictly 1 flag
    // pair (8 bytes), keeping parity across the entire run!
    let flags = "🇦🇧".repeat(25);
    assert_eq!(flags.len(), 200);
    let mut doc_ri = EditorDocument::from_text(&flags);
    doc_ri.set_selection(SelectionSet::caret(flags.len()));
    doc_ri
        .apply_edit(
            doc_ri.selection().build_backspace(doc_ri.rope()).unwrap(),
            10,
        )
        .unwrap();
    assert_eq!(doc_ri.rope().len_bytes(), 192);
    assert_eq!(doc_ri.rope(), &"🇦🇧".repeat(24));

    let mut doc_ri_fwd = EditorDocument::from_text(&flags);
    doc_ri_fwd.set_selection(SelectionSet::caret(0));
    doc_ri_fwd
        .apply_edit(
            doc_ri_fwd
                .selection()
                .build_delete_forward(doc_ri_fwd.rope())
                .unwrap(),
            10,
        )
        .unwrap();
    assert_eq!(doc_ri_fwd.rope().len_bytes(), 192);
    assert_eq!(doc_ri_fwd.rope(), &"🇦🇧".repeat(24));
}

#[test]
fn virtual_viewport_cross_document_switch_never_reuses_stale_slots_or_overrides() {
    // P1-5: Switching between two `EditorDocument`s that BOTH have `revision == 0` must never
    // serve stale text OR stale height overrides!
    let doc_a = EditorDocument::from_text("alpha-0\nalpha-1\nalpha-2");
    let doc_b = EditorDocument::from_text("beta-0\nbeta-1\nbeta-2");
    assert_eq!(doc_a.revision(), 0);
    assert_eq!(doc_b.revision(), 0);

    let mut viewport = VirtualLineViewport::new(ViewportConfig::default());
    viewport.project_with_doc_id(
        1,
        doc_a.rope(),
        1,
        ViewportWindow::new(0., 200.),
        &[],
        doc_a.selection(),
    );
    assert_eq!(viewport.slot_for_line(0).unwrap().text(), "alpha-0");
    let _ = viewport.extents_mut().set_line_height(0, 64.0);
    viewport.project_with_doc_id(
        1,
        doc_a.rope(),
        1,
        ViewportWindow::new(0., 200.),
        &[],
        doc_a.selection(),
    );
    assert_eq!(viewport.extents().line_height(0), 64.0);

    // Switch to `doc_b` on the SAME viewport instance.
    viewport.project_with_doc_id(
        2,
        doc_b.rope(),
        1,
        ViewportWindow::new(0., 200.),
        &[],
        doc_b.selection(),
    );
    assert_eq!(viewport.slot_for_line(0).unwrap().text(), "beta-0");
    assert_eq!(viewport.slot_for_line(1).unwrap().text(), "beta-1");
    assert_eq!(viewport.extents().override_count(), 0);
    assert_eq!(viewport.extents().line_height(0), 20.0);

    // Unkeyed `viewport.project` switching between two distinct `Rope`s at rev 1 also refreshes!
    let rope_1 = Rope::from_text("first-doc-line0\nfirst-doc-line1");
    let rope_2 = Rope::from_text("second-doc-line0\nsecond-doc-line1");
    let sel = SelectionSet::caret(0);
    let mut vp2 = VirtualLineViewport::new(ViewportConfig::default());
    vp2.project(&rope_1, 1, 0.0, 200.0, &[], &sel);
    let _ = vp2.extents_mut().set_line_height(0, 50.0);
    vp2.project(&rope_1, 1, 0.0, 200.0, &[], &sel);
    assert_eq!(vp2.slot_for_line(0).unwrap().text(), "first-doc-line0");
    assert_eq!(vp2.extents().override_count(), 1);

    vp2.project(&rope_2, 1, 0.0, 200.0, &[], &sel);
    assert_eq!(vp2.slot_for_line(0).unwrap().text(), "second-doc-line0");
    assert_eq!(vp2.extents().override_count(), 0);
}

#[test]
fn undo_history_coalesced_typing_streak_bounds_memory_without_quadratic_split_growth() {
    // P2-1: 2,000 coalesced single-char typing edits stay linear in memory (no O(K^2)
    // split_boundaries accumulation) and undo/redo losslessly!
    let mut doc = configured_view(
        "prefix:",
        HistoryConfig::default().with(|c| {
            c.merge_window_ms = 1_000;
            c.max_bytes = 256 * 1024;
        }),
    );
    doc.set_selection(SelectionSet::caret(doc.rope().len_bytes()));

    for i in 0..2_000u64 {
        doc.insert_text("a", fret_core::text::BeforeInputKind::InsertText, 100 + i)
            .unwrap();
    }
    assert_eq!(doc.document().unwrap().history().undo_depth(), 1);
    assert!(
        doc.document().unwrap().history().total_bytes() < 64_000,
        "coalesced 2k typing streak should stay compact, got {} B",
        doc.document().unwrap().history().total_bytes()
    );
    assert_eq!(doc.rope().len_bytes(), 7 + 2_000);

    assert!(doc.undo().unwrap());
    assert_eq!(doc.rope(), "prefix:");
    assert!(doc.redo().unwrap());
    assert_eq!(doc.rope().len_bytes(), 7 + 2_000);
}

fn user_decorations() -> fret_editor::RangeSet<Decoration> {
    let mut b = RangeSetBuilder::new();
    b.add(
        0,
        5,
        Decoration::syntax(fret_editor::palette_color(Color::WHITE)),
    );
    b.add_point(
        2,
        Decoration::inlay(
            ": str",
            fret_editor::palette_color(Color::WHITE),
            fret_editor::palette_color(Color::BLACK),
        ),
    );
    b.build()
}

#[test]
fn tracked_view_channels_coalesce_and_obey_the_history_budget() {
    use fret_editor::{DecorationChannelKind, EditorStore, EditorView};
    use std::{cell::RefCell, rc::Rc};
    let mut store = EditorStore::new();
    let doc = store.open_document("hello", Default::default());
    let owner = store.open_view(doc).unwrap();
    let writer = store.open_view(doc).unwrap();
    let saved = user_decorations();
    store
        .view_channel(owner, "notes")
        .unwrap()
        .publish_as(1, saved.clone(), DecorationChannelKind::UserTracked)
        .unwrap();
    let shared = Rc::new(RefCell::new(store));
    let mut view = EditorView::from_store(shared.clone(), writer).unwrap();
    view.set_selection(SelectionSet::caret(5));
    for i in 0..5 {
        assert!(view.backspace(i).unwrap());
    }
    assert_eq!(view.try_document().unwrap().history().undo_depth(), 1);
    let notes = || {
        shared
            .borrow()
            .view(owner)
            .unwrap()
            .channel("notes")
            .unwrap()
            .values()
            .clone()
    };
    assert!(notes().is_empty());
    assert!(view.undo().unwrap());
    assert_eq!(notes(), saved);
    assert!(view.redo().unwrap());
    assert!(notes().is_empty());
    let with_notes = view.try_document().unwrap().history().total_bytes();
    shared
        .borrow_mut()
        .configure_history(doc, HistoryConfig::default().with(|c| c.max_bytes = 0))
        .unwrap();
    assert!(view.try_document().unwrap().history().total_bytes() < with_notes);
    assert!(view.undo().unwrap());
    assert_eq!(view.rope(), "hello");
    assert!(notes().is_empty());
}

#[test]
fn tracked_undo_restores_deleted_marks_and_inlays_without_overwriting_new_generations() {
    let mut store = fret_editor::EditorStore::new();
    let key = store.open_document("hello world", Default::default());
    let view = store.open_view(key).unwrap();
    let original_layer = user_decorations();
    store
        .document_channel(key, "tokens")
        .unwrap()
        .publish_as(
            1,
            original_layer.clone(),
            fret_editor::DecorationChannelKind::UserTracked,
        )
        .unwrap();
    store
        .set_selection(view, SelectionSet::single(SelectionRange::new(0, 5)))
        .unwrap();
    use fret_editor::CommandId;
    store
        .execute_command(view, CommandId::DeleteBackward, 100)
        .unwrap();
    assert_eq!(store.document(key).unwrap().rope(), " world");
    assert!(
        store
            .document(key)
            .unwrap()
            .channel("tokens")
            .unwrap()
            .values()
            .is_empty()
    );
    store.execute_command(view, CommandId::Undo, 101).unwrap();
    assert_eq!(store.document(key).unwrap().rope(), "hello world");
    let channel = store.document(key).unwrap().channel("tokens").unwrap();
    assert_eq!(channel.generation(), 1);
    assert_eq!(channel.values(), &original_layer);
    store.execute_command(view, CommandId::Redo, 102).unwrap();
    assert_eq!(store.document(key).unwrap().rope(), " world");
    assert!(
        store
            .document(key)
            .unwrap()
            .channel("tokens")
            .unwrap()
            .values()
            .is_empty()
    );
    // External replacement on the layer must NOT be clobbered by stale snapshots on undo; instead
    // it maps cleanly through the inverse ChangeDesc!
    let mut ext_b = RangeSetBuilder::new();
    ext_b.add(
        1,
        6,
        Decoration::wavy_underline(fret_editor::palette_color(Color::WHITE)),
    ); // "world" at bytes 1..6
    store
        .document_channel(key, "tokens")
        .unwrap()
        .publish_as(
            3,
            ext_b.build(),
            fret_editor::DecorationChannelKind::UserTracked,
        )
        .unwrap();
    store.execute_command(view, CommandId::Undo, 103).unwrap();
    let doc = store.document(key).unwrap();
    assert_eq!(doc.rope(), "hello world");
    let mut collected = Vec::new();
    doc.channel("tokens")
        .unwrap()
        .values()
        .between(0, doc.rope().len_bytes(), |from, to, dec| {
            collected.push((from, to, dec.clone()));
        });
    assert_eq!(
        collected,
        vec![(
            6,
            11,
            Decoration::wavy_underline(fret_editor::palette_color(Color::WHITE))
        )]
    );
}

#[test]
fn store_undo_and_redo_allow_provider_republication_and_map_fresh_decorations() {
    // Deletion retires provider output. Undo restores the text while the channel
    // retains its publication fence until the provider supplies fresh ranges.
    let mut store = fret_editor::EditorStore::new();
    let key = store.open_document("hello world", Default::default());
    let view = store.open_view(key).unwrap();
    let original_layer = user_decorations();
    store
        .document_channel(key, "tokens")
        .unwrap()
        .publish(1, original_layer.clone())
        .unwrap();
    store
        .set_selection(view, SelectionSet::single(SelectionRange::new(0, 5)))
        .unwrap();
    use fret_editor::CommandId;
    store
        .execute_command(view, CommandId::DeleteBackward, 100)
        .unwrap();
    assert_eq!(store.document(key).unwrap().rope(), " world");
    assert!(
        store
            .document(key)
            .unwrap()
            .channel("tokens")
            .unwrap()
            .values()
            .is_empty()
    );
    store.execute_command(view, CommandId::Undo, 101).unwrap();
    assert_eq!(store.document(key).unwrap().rope(), "hello world");
    let channel = store.document(key).unwrap().channel("tokens").unwrap();
    assert_eq!(channel.generation(), 1);
    assert!(channel.values().is_empty());
    store
        .document_channel(key, "tokens")
        .unwrap()
        .publish(2, original_layer.clone())
        .unwrap();
    assert_eq!(
        store
            .document(key)
            .unwrap()
            .channel("tokens")
            .unwrap()
            .values(),
        &original_layer
    );
    store.execute_command(view, CommandId::Redo, 102).unwrap();
    assert_eq!(store.document(key).unwrap().rope(), " world");
    assert!(
        store
            .document(key)
            .unwrap()
            .channel("tokens")
            .unwrap()
            .values()
            .is_empty()
    );
    // External replacement on the layer must NOT be clobbered by stale snapshots on undo; instead
    // it maps cleanly through the inverse ChangeDesc!
    let mut ext_b = RangeSetBuilder::new();
    ext_b.add(
        1,
        6,
        Decoration::wavy_underline(fret_editor::palette_color(Color::WHITE)),
    ); // "world" at bytes 1..6
    store
        .document_channel(key, "tokens")
        .unwrap()
        .publish(3, ext_b.build())
        .unwrap();
    store.execute_command(view, CommandId::Undo, 103).unwrap();
    let doc = store.document(key).unwrap();
    assert_eq!(doc.rope(), "hello world");
    let mut collected = Vec::new();
    doc.channel("tokens")
        .unwrap()
        .values()
        .between(0, doc.rope().len_bytes(), |from, to, dec| {
            collected.push((from, to, dec.clone()));
        });
    assert_eq!(
        collected,
        vec![(
            6,
            11,
            Decoration::wavy_underline(fret_editor::palette_color(Color::WHITE))
        )]
    );
}

#[test]
fn selection_builders_normalize_post_edit_crlf_seams_and_duplicate_carets() {
    // P2-3: All SelectionSet::build_* builders normalize post-edit newly formed `\r\n` seams and
    // duplicate carets directly inside `MultiCursorEdit::selection()`!

    // 1. Inserting `\r` right before `\n` must never leave caret between `\r` and `\n`.
    let mut rope1 = Rope::from_text("a\nb");
    let sel1 = SelectionSet::caret(1);
    let edit1 = sel1.build_insert_text(&rope1, "\r").unwrap();
    rope1.apply_change_set(edit1.changes()).unwrap();
    assert_eq!(rope1, "a\r\nb");
    assert!(rope1.is_valid_cursor_boundary(edit1.selection().primary().head));

    // 2. Deleting `X` inside `\rX\n` (via backspace, delete_forward, and replace) fuses `\r\n`
    //    and snaps the resulting caret out of the CRLF seam!
    for mode in 0..3 {
        let mut r = Rope::from_text("a\rX\nb");
        let edit = match mode {
            0 => SelectionSet::caret(3).build_backspace(&r).unwrap(),
            1 => SelectionSet::caret(2).build_delete_forward(&r).unwrap(),
            _ => SelectionSet::single(SelectionRange::new(2, 3))
                .build_insert_text(&r, "")
                .unwrap(),
        };
        r.apply_change_set(edit.changes()).unwrap();
        assert_eq!(r, "a\r\nb", "mode={mode}");
        assert!(
            r.is_valid_cursor_boundary(edit.selection().primary().head),
            "mode={mode} left caret mid-CRLF at {}",
            edit.selection().primary().head
        );
    }

    // 3. Deleting touching selections `[0..3)` and `[3..6)` collapses duplicate carets to 1 caret!
    let mut r_dup = Rope::from_text("abcdef");
    let touching = SelectionSet::from_ranges(
        [SelectionRange::new(0, 3), SelectionRange::new(3, 6)],
        1,
        &r_dup,
    );
    assert_eq!(touching.len(), 2);
    let edit_dup = touching.build_backspace(&r_dup).unwrap();
    r_dup.apply_change_set(edit_dup.changes()).unwrap();
    assert_eq!(r_dup, "");
    assert_eq!(edit_dup.selection().len(), 1);
    assert_eq!(edit_dup.selection().primary(), SelectionRange::caret(0));

    // 4. `build_paste` inserting `\r` right before `\n` at 3 cursors (2 clipboard lines != 3
    //    cursors -> full-text paste at every cursor) snaps all 3 carets out of `\r\n`!
    let mut r_paste = Rope::from_text("a\nb\nc\nd");
    let s_paste = SelectionSet::from_ranges(
        [
            SelectionRange::caret(1),
            SelectionRange::caret(3),
            SelectionRange::caret(5),
        ],
        0,
        &r_paste,
    );
    let edit_paste = s_paste.build_paste(&r_paste, "\r").unwrap();
    r_paste.apply_change_set(edit_paste.changes()).unwrap();
    assert_eq!(r_paste, "a\r\nb\r\nc\r\nd");
    for range in edit_paste.selection().ranges() {
        assert!(r_paste.is_valid_cursor_boundary(range.head));
        assert!(r_paste.is_valid_cursor_boundary(range.anchor));
    }

    // 5. `build_outdent` on `\r \n` never leaves a mid-CRLF caret.
    let mut r_out = Rope::from_text("\r \n");
    let s_out = SelectionSet::caret(2); // after space, before `\n`
    let edit_out = s_out.build_outdent(&r_out, 1).unwrap();
    r_out.apply_change_set(edit_out.changes()).unwrap();
    assert_eq!(r_out, "\r\n");
    assert!(r_out.is_valid_cursor_boundary(edit_out.selection().primary().head));
}

#[test]
fn interactive_cursor_placement_and_ctrl_d_word_seed_snap_to_grapheme_boundaries() {
    // P2-4: `add_cursor_below` / `add_cursor_above` never land inside `e\u{0301}` or ZWJ emoji!
    let r = Rope::from_text("xx\ne\u{0301}z\n👨‍👩‍👧‍👦z");
    // Place caret at col 1 on line 0 (`"x|x"`).
    let s0 = SelectionSet::caret(1);
    let s1 = s0.add_cursor_below(&r);
    let line1_head = s1.ranges()[1].head;
    let line1_start = r.line_start_byte(1).unwrap();
    // On `"e\u{0301}z"`, byte offset `line1_start + 1` is INSIDE `e\u{0301}`! Must snap cleanly.
    assert_ne!(line1_head, line1_start + 1);
    assert!(line1_head == line1_start || line1_head == line1_start + "e\u{0301}".len());

    // Place caret at col 2 on line 0 (`"xx|"`), add cursor down to ZWJ line -> must NOT split ZWJ!
    let r_zwj = Rope::from_text("xxxx\n👨‍👩‍👧‍👦!");
    let s_zwj = SelectionSet::caret(2).add_cursor_below(&r_zwj);
    let zwj_start = r_zwj.line_start_byte(1).unwrap();
    let zwj_len = "👨‍👩‍👧‍👦".len();
    let zwj_head = s_zwj.ranges()[1].head;
    assert!(
        zwj_head == zwj_start || zwj_head == zwj_start + zwj_len,
        "caret {zwj_head} split ZWJ cluster [{zwj_start}..{}]",
        zwj_start + zwj_len
    );

    // `Ctrl+D` collapsed word seeding on `"cafe\u{0301} cafe\u{0301}"` keeps the combining mark!
    let cafe = Rope::from_text("cafe\u{0301} cafe\u{0301}");
    let seed = SelectionSet::caret(2).select_next_occurrence(&cafe);
    assert_eq!(seed.len(), 1);
    assert_eq!(seed.primary().range(), 0.."cafe\u{0301}".len());
    let next = seed.select_next_occurrence(&cafe);
    assert_eq!(next.len(), 2);
    assert_eq!(
        next.ranges()[1].range(),
        ("cafe\u{0301} ".len())..cafe.len_bytes()
    );
}

#[test]
fn select_next_and_all_occurrences_skip_overlapping_and_mid_crlf_candidates_preserving_primary() {
    // P2-5: Overlapping candidate skipped, primary direction & identity preserved!
    let r = Rope::from_text("ababa ababa");
    // Reversed primary selecting `"bab"` at `[1..4)` (anchor = 4, head = 1).
    let s0 = SelectionSet::single(SelectionRange::new(4, 1));
    assert!(s0.primary().is_reversed());

    let s1 = s0.select_next_occurrence(&r);
    assert_eq!(s1.len(), 2);
    assert_eq!(s1.ranges()[0], SelectionRange::new(4, 1));
    assert_eq!(s1.ranges()[1].range(), 7..10);
    // Primary identity & reversed direction preserved (newly added occurrence becomes primary or
    // existing reversed range stays reversed).
    assert!(s1.ranges()[0].is_reversed());

    // `select_all_occurrences` on `"ababa"` with `[1..4)` skips overlapping `[2..5)` / `[0..3)`
    // and keeps original reversed primary `[4..1]` intact!
    let all = s0.select_all_occurrences(&r);
    assert_eq!(all.len(), 2);
    assert_eq!(all.ranges()[all.primary_index()], SelectionRange::new(4, 1));
    assert_eq!(all.ranges()[1].range(), 7..10);

    // Mid-CRLF safety: searching standalone `"\n"` must NEVER select the `"\n"` inside `"\r\n"`!
    let crlf_rope = Rope::from_text("\r\n\n\r\n\n");
    let lf_sel = SelectionSet::single(SelectionRange::new(2, 3)); // first standalone `\n`
    let lf_next = lf_sel.select_next_occurrence(&crlf_rope);
    assert_eq!(lf_next.len(), 2);
    assert_eq!(lf_next.ranges()[1].range(), 5..6); // second standalone `\n`, skipping both `\r\n`!
    let lf_all = lf_sel.select_all_occurrences(&crlf_rope);
    assert_eq!(lf_all.len(), 2);
    for r_sel in lf_all.ranges() {
        assert!(crlf_rope.is_valid_cursor_boundary(r_sel.anchor));
        assert!(crlf_rope.is_valid_cursor_boundary(r_sel.head));
    }
}

#[test]
fn selection_set_from_ranges_and_normalize_allocate_zero_bytes_for_up_to_4_cursors() {
    // P2-6: True stack-only 0 B sort & merge path for 1..=4 cursors!
    let rope = Rope::from_text("alpha beta gamma delta epsilon");
    let info = allocation_counter::measure(|| {
        let s1 = SelectionSet::from_ranges([SelectionRange::new(5, 0)], 0, &rope);
        assert_eq!(s1.len(), 1);
        let _ = s1.normalize(&rope);

        let s2 = SelectionSet::from_ranges(
            [SelectionRange::new(15, 11), SelectionRange::new(0, 5)],
            0,
            &rope,
        );
        assert_eq!(s2.len(), 2);
        let _ = s2.normalize(&rope);

        let s3 = SelectionSet::from_ranges(
            [
                SelectionRange::new(20, 17),
                SelectionRange::new(3, 8),
                SelectionRange::new(0, 5), // overlaps [3..8) -> merges inline!
            ],
            1,
            &rope,
        );
        assert_eq!(s3.len(), 2);

        let s4 = SelectionSet::from_ranges(
            [
                SelectionRange::caret(25),
                SelectionRange::new(14, 11),
                SelectionRange::caret(6),
                SelectionRange::new(0, 4),
            ],
            2,
            &rope,
        );
        assert_eq!(s4.len(), 4);
        let s4n = s4.normalize(&rope);
        assert_eq!(s4n.len(), 4);
    });
    assert_eq!(
        (info.count_total, info.bytes_total),
        (0, 0),
        "1..=4 cursor SelectionSet::from_ranges + normalize must allocate 0 B, got {info:?}"
    );
}

#[test]
fn multi_cursor_indent_outdent_and_select_all_scale_linearly_to_1500_cursors() {
    // P2-7: 1,500 cursors across 1,500 lines using monotone ChangeMapCursor & O(log K) dedup.
    const COUNT: usize = 1_500;
    let mut text = String::with_capacity(COUNT * 16);
    for i in 0..COUNT {
        text.push_str(&format!("  item_{i:04}\n"));
    }
    let mut rope = Rope::from_text(&text);

    let all = SelectionSet::single(SelectionRange::new(2, 7)).select_all_occurrences(&rope);
    assert_eq!(all.len(), COUNT);

    let ind_edit = all.build_indent(&rope, "  ").unwrap();
    rope.apply_change_set(ind_edit.changes()).unwrap();
    assert_eq!(rope.line_text(0).as_deref(), Some("    item_0000"));
    assert_eq!(rope.line_text(COUNT - 1).as_deref(), Some("    item_1499"));
    assert_eq!(ind_edit.selection().len(), COUNT);

    let out_edit = ind_edit.selection().build_outdent(&rope, 2).unwrap();
    rope.apply_change_set(out_edit.changes()).unwrap();
    assert_eq!(rope.line_text(0).as_deref(), Some("  item_0000"));
    assert_eq!(rope.line_text(COUNT - 1).as_deref(), Some("  item_1499"));
    assert_eq!(out_edit.selection().len(), COUNT);
}

#[test]
fn virtual_viewport_clamps_effective_scroll_y_and_backfills_on_shrink_or_grow() {
    // P2-9: Clamping effective_scroll_y to 0..=max(total_height - viewport_height, 0) backfills
    // visible lines cleanly when the document shrinks or the viewport grows taller!
    let mut raw100 = String::new();
    for i in 0..100 {
        raw100.push_str(&format!("line-{i:03}"));
        if i + 1 < 100 {
            raw100.push('\n');
        }
    }
    let rope100 = Rope::from_text(&raw100);
    assert_eq!(rope100.line_count(), 100);
    let sel = SelectionSet::caret(0);
    let mut vp = VirtualLineViewport::new(ViewportConfig::default().with(|c| {
        c.default_line_height = 20.0;
        c.overscan_lines = 0;
    }));

    // Total height = 2000px, viewport = 600px -> max_scroll = 1400px.
    vp.project(&rope100, 1, 1400.0, 600.0, &[], &sel);
    assert_eq!(vp.effective_scroll_y(), 1400.0);
    assert_eq!(vp.visible_lines(), 70..100);

    // Overshooting scroll clamps cleanly to 1400px.
    vp.project(&rope100, 1, 9_999.0, 600.0, &[], &sel);
    assert_eq!(vp.effective_scroll_y(), 1400.0);
    assert_eq!(vp.visible_lines(), 70..100);

    // Growing viewport height from 600px to 1200px at scroll_y = 1400px clamps to 800px & backfills!
    vp.project(&rope100, 1, 1400.0, 1200.0, &[], &sel);
    assert_eq!(vp.effective_scroll_y(), 800.0);
    assert_eq!(vp.visible_lines(), 40..100);

    // Shrinking document to 20 lines (400px < 600px viewport) clamps to 0.0 & shows 0..20!
    let mut raw20 = String::new();
    for i in 0..20 {
        raw20.push_str(&format!("short-{i:02}"));
        if i + 1 < 20 {
            raw20.push('\n');
        }
    }
    let rope20 = Rope::from_text(&raw20);
    vp.project(&rope20, 2, 1400.0, 600.0, &[], &sel);
    assert_eq!(vp.effective_scroll_y(), 0.0);
    assert_eq!(vp.visible_lines(), 0..20);
}

#[test]
fn virtual_viewport_apply_change_desc_and_anchored_height_compensate_reading_anchor() {
    // P2-10: `set_line_height_anchored` & `apply_change_desc` shift/invalidate overrides and
    // return exact scroll compensation delta holding the visible anchor line at 0.0 px drift!
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!("row-{i:02}\n"));
    }
    let mut rope = Rope::from_text(&text);
    let sel = SelectionSet::caret(0);
    let mut vp = VirtualLineViewport::new(ViewportConfig::default().with(|c| {
        c.default_line_height = 20.0;
        c.overscan_lines = 0;
    }));
    let _ = vp.extents_mut().set_line_height(2, 60.0);
    let _ = vp.extents_mut().set_line_height(10, 80.0);
    let _ = vp.extents_mut().set_line_height(25, 50.0);

    // Anchor viewport precisely on line 20.
    let mut scroll_y = vp.extents().line_offset(20);
    vp.project(&rope, 1, scroll_y, 200.0, &[], &sel);
    assert_eq!(vp.visible_lines().start, 20);
    assert_eq!(vp.slot_for_line(20).unwrap().text(), "row-20");

    // Measuring line 5 above viewport returns +24.0; applying it keeps "row-20" at top!
    let comp_above = vp.set_line_height_anchored(5, 44.0);
    assert!((comp_above - 24.0).abs() < 1e-9);
    scroll_y += comp_above;
    vp.project(&rope, 1, scroll_y, 200.0, &[], &sel);
    assert_eq!(vp.visible_lines().start, 20);
    assert_eq!(vp.slot_for_line(20).unwrap().text(), "row-20");

    // Measuring line 22 inside viewport returns 0.0 (does not jerk scroll).
    assert_eq!(vp.set_line_height_anchored(22, 40.0), 0.0);

    // Insert 3 full lines at start of line 4: overrides >= 4 shift by +3, anchor shifts 20 -> 23!
    let old_rope = rope.clone();
    let insert_at = old_rope.line_start_byte(4).unwrap();
    let cs = ChangeSet::from_edits(
        old_rope.len_bytes(),
        [TextEdit::insert(insert_at, "newA\nnewB\nnewC\n")],
    )
    .unwrap();
    rope.apply_change_set(&cs).unwrap();
    let comp_edit = vp.apply_change_desc(&old_rope, &rope, cs.desc(), 2);
    assert!((comp_edit - 60.0).abs() < 1e-9);
    assert_eq!(vp.extents().line_height(2), 60.0); // untouched above insert
    assert_eq!(vp.extents().line_height(8), 44.0); // 5 -> 8
    assert_eq!(vp.extents().line_height(13), 80.0); // 10 -> 13
    assert_eq!(vp.extents().line_height(28), 50.0); // 25 -> 28
    scroll_y += comp_edit;
    vp.project(&rope, 2, scroll_y, 200.0, &[], &sel);
    assert_eq!(vp.visible_lines().start, 23);
    assert_eq!(vp.slot_for_line(23).unwrap().text(), "row-20");

    // Editing line 13 in-place invalidates line 13's override while preserving line 28!
    let old_rope2 = rope.clone();
    let l13_start = old_rope2.line_start_byte(13).unwrap();
    let cs2 = ChangeSet::from_edits(
        old_rope2.len_bytes(),
        [TextEdit::replace(l13_start, l13_start + 2, "ZZ")],
    )
    .unwrap();
    rope.apply_change_set(&cs2).unwrap();
    let comp_in_place = vp.apply_change_desc(&old_rope2, &rope, cs2.desc(), 3);
    // Line 13 dropped from 80px to 20px (-60px) above anchor line 23!
    assert!((comp_in_place - (-60.0)).abs() < 1e-9);
    assert_eq!(vp.extents().line_height(13), 20.0);
    assert_eq!(vp.extents().line_height(28), 50.0);
}

#[test]
fn virtual_viewport_prewarm_shrink_to_zero_restore_and_reverse_scroll_zero_alloc() {
    // P2-11: Calling `prewarm` AFTER active projection must reserve full `max_window_lines` on
    // `spare_slots` so shrinking to height=0, restoring, and reverse-scrolling allocate 0 B!
    let mut raw = String::with_capacity(2_000 * 24);
    for i in 0..2_000 {
        raw.push_str(&format!("line_{i:04}_payload\n"));
    }
    let rope = Rope::from_text(&raw);
    let sel = SelectionSet::caret(0);
    let mut vp = VirtualLineViewport::new(ViewportConfig::default().with(|c| {
        c.default_line_height = 20.0;
        c.overscan_lines = 4;
    }));

    // Actively project FIRST (fills `slots` while `spare_slots` is still empty).
    vp.project(&rope, 1, 1000.0, 600.0, &[], &sel);
    assert_eq!(vp.window_lines().len(), 38);

    // Prewarm AFTER active projection.
    vp.prewarm(48, 64, 32);

    let info = allocation_counter::measure(|| {
        // 1. Shrink viewport to 0 height -> moves all 38 active slots into `spare_slots`!
        vp.project(&rope, 1, 1000.0, 0.0, &[], &sel);
        assert_eq!(vp.window_lines().len(), 0);
        // 2. Restore viewport height -> reclaims slots from `spare_slots`!
        vp.project(&rope, 1, 1000.0, 600.0, &[], &sel);
        assert_eq!(vp.window_lines().len(), 38);
        // 3. Reverse-scroll 30 lines and forward-scroll 30 lines!
        for step in 1..=30 {
            vp.project(&rope, 1, 1000.0 - step as f64 * 20.0, 600.0, &[], &sel);
        }
        for step in 1..=30 {
            vp.project(&rope, 1, 400.0 + step as f64 * 20.0, 600.0, &[], &sel);
        }
    });
    assert_eq!(
        (info.count_total, info.bytes_total),
        (0, 0),
        "project -> prewarm -> shrink-to-0 -> restore -> reverse-scroll must allocate 0 B, got {info:?}"
    );
}

#[test]
fn line_extent_index_chunked_fenwick_matches_flat_oracle_across_multiple_blocks_and_negative_deltas()
 {
    // P2-12: Exhaustive oracle verification across >3 Fenwick blocks (220+ overrides) with BOTH
    // taller (> default) AND shorter (< default, negative delta!) heights, plus updates & clears!
    const N: usize = 600;
    const DEFAULT_H: f32 = 20.0;
    let mut oracle = vec![DEFAULT_H; N];
    let mut extents = LineExtentIndex::new(DEFAULT_H);
    let mut rng = Rng(0x517C_C1B7_2722_0A95_u64);

    let heights = [4.0_f32, 8.0, 12.5, 20.0, 35.0, 64.0, 110.0];
    for _ in 0..320 {
        let line = rng.range(N);
        let h = heights[rng.range(heights.len())];
        oracle[line] = h;
        let _ = extents.set_line_height(line, h);
    }
    // Exercise explicit clears across blocks as well.
    for _ in 0..40 {
        let line = rng.range(N);
        oracle[line] = DEFAULT_H;
        extents.clear_line_height(line);
    }
    assert!(
        extents.override_count() > 130,
        "expected > 2 full 64-entry blocks, got {}",
        extents.override_count()
    );

    // Build exact flat prefix sum oracle.
    let mut prefix = Vec::with_capacity(N + 1);
    let mut acc = 0.0_f64;
    prefix.push(0.0);
    for &h in &oracle {
        acc += f64::from(h);
        prefix.push(acc);
    }

    for (line, &exp) in prefix.iter().enumerate() {
        let got = extents.line_offset(line);
        assert!(
            (got - exp).abs() < 1e-6,
            "line_offset({line}): got {got}, expected {exp}"
        );
    }

    // Verify `line_at_offset` at every line's top, midpoint, and just-before-bottom, plus OOB!
    for line in 0..N {
        let top = prefix[line];
        let bottom = prefix[line + 1];
        let mid = 0.5 * (top + bottom);
        let near_end = bottom - 1e-4;
        assert_eq!(extents.line_at_offset(top, N), line, "top of line {line}");
        assert_eq!(extents.line_at_offset(mid, N), line, "mid of line {line}");
        assert_eq!(
            extents.line_at_offset(near_end, N),
            line,
            "near_end of line {line}"
        );
    }
    assert_eq!(extents.line_at_offset(prefix[N] + 500.0, N), N - 1);
    assert_eq!(extents.line_at_offset(-10.0, N), 0);

    // Queries allocate strictly 0 B.
    let info = allocation_counter::measure(|| {
        for i in 0..N {
            let y = extents.line_offset(i);
            assert_eq!(extents.line_at_offset(y + 0.5, N), i);
        }
    });
    assert_eq!((info.count_total, info.bytes_total), (0, 0));
}

#[test]
fn virtual_viewport_snaps_mid_utf8_mark_and_widget_offsets_safely() {
    // P2-13: Projected Marks and Inlays with mid-UTF-8 byte offsets snap to valid char boundaries
    // so slicing `&slot.text()[mark.local_range]` never panics!
    let rope = Rope::from_text("汉字🦀abc");
    // '汉' = 0..3, '字' = 3..6, '🦀' = 6..10, "abc" = 10..13
    let mut b = RangeSetBuilder::new();
    b.add(
        1,
        8,
        Decoration::syntax(fret_editor::palette_color(Color::WHITE)),
    ); // mid-'汉' to mid-'🦀'!
    b.add_point(
        4,
        Decoration::inlay(
            "hint",
            fret_editor::palette_color(Color::WHITE),
            fret_editor::palette_color(Color::BLACK),
        ),
    ); // mid-'字'!
    let decs = [b.build()];

    let sel = SelectionSet::caret(0);
    let mut vp = VirtualLineViewport::new(ViewportConfig::default());
    vp.project(&rope, 1, 0.0, 100.0, &decs, &sel);

    let slot = vp.slot_for_line(0).unwrap();
    assert_eq!(vp.marks().len(), 1);
    let mark = &vp.marks()[0];
    assert!(slot.text().is_char_boundary(mark.local_range.start));
    assert!(slot.text().is_char_boundary(mark.local_range.end));
    assert_eq!(&slot.text()[mark.local_range.clone()], "汉字🦀");

    assert_eq!(vp.inlays().len(), 1);
    let inlay = &vp.inlays()[0];
    assert!(slot.text().is_char_boundary(inlay.local_byte));
    assert_eq!(inlay.local_byte, 3); // snapped to floor boundary before '字'
}

fn configured_view(text: &str, config: HistoryConfig) -> fret_editor::EditorView {
    let mut store = fret_editor::EditorStore::new();
    let key = store.open_document(text, Default::default());
    store.configure_history(key, config).unwrap();
    let view = store.open_view(key).unwrap();
    fret_editor::EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), view)
        .unwrap()
}
