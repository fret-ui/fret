use super::*;

#[test]
fn selection_clips_crossing_marks_objects_and_graphemes() {
    let object = InlineObject::default();
    let content = InlineContent::from_parts(
        "ax\u{fffc}e\u{301}!",
        vec![(2, object.clone())],
        vec![
            MarkSpan::new(0..8, MarkKind::Italic),
            MarkSpan::new(1..9, MarkKind::Bold),
        ],
    )
    .unwrap();
    let selected = content.slice(2..8).unwrap();
    assert_eq!(selected.objects().entries(), [(0, object)]);
    assert_eq!(
        selected.marks().spans(),
        [
            MarkSpan::new(0..6, MarkKind::Bold),
            MarkSpan::new(0..6, MarkKind::Italic)
        ]
    );
    for at in [3, 4, 6, 7, 10] {
        assert_eq!(content.slice(1..at), Err(DocError::InvalidBoundary))
    }
    let mut block = para("");
    block.content = content;
    let d = doc(vec![
        block,
        code("a🌍b"),
        Block::new(BlockKind::Divider, ""),
        Block::new(BlockKind::Toggle { collapsed: true }, "fold")
            .with_children(vec![para("hidden")]),
    ]);
    let read = |i, a, b| {
        let id = root(&d, i);
        d.state()
            .extract_selection(&DocSelection::Text(point(id, a), point(id, b)))
    };
    let slice = read(0, 8, 2).unwrap();
    assert_eq!(slice.plain_text(), "�e\u{301}");
    assert_eq!(slice, DocSlice::Inline(Arc::new(selected)));
    assert_eq!(read(1, 5, 1), Ok(DocSlice::text("🌍")));
    assert_eq!(read(1, 2, 5), Err(DocError::InvalidBoundary));
    assert_eq!(read(2, 1, 1), Ok(DocSlice::text("")));
    assert_eq!(
        read(2, 1, 0),
        Ok(DocSlice::Blocks(vec![Block::new(BlockKind::Divider, "")]))
    );
    let hidden = d.state().child(Owner(root(&d, 3)), 0).unwrap();
    assert_eq!(
        d.state()
            .extract_selection(&DocSelection::Text(point(hidden, 0), point(hidden, 1))),
        Err(DocError::InvalidBoundary)
    );
}
#[test]
fn equality_ignores_storage_and_object_capacity() {
    let mut d = doc(vec![para(&"x".repeat(18000))]);
    let id = root(&d, 0);
    d.apply(Step::text(id, 10000..18000, "")).unwrap();
    let block = &d.state().export_blocks()[0];
    assert!(matches!(block.content.storage(), BlockText::Rope(_)));
    assert_eq!(block, &para(&"x".repeat(10000)));
    let entries = (0..20).map(|i| (3 * i, InlineObject::default())).collect();
    let text = OBJECT.to_string().repeat(20);
    let c = InlineContent::from_parts(&text, entries, vec![]).unwrap();
    let mut objects = c.objects().entries();
    objects[0].1.payload.reserve(100);
    assert_eq!(
        c,
        InlineContent::from_parts(&text, objects, vec![]).unwrap()
    );
    assert_eq!(
        c.slice(3..6).unwrap().objects().entries(),
        [(0, InlineObject::default())]
    );
}
#[test]
fn structural_and_directed_ranges_preserve_only_covered_content() {
    let source = vec![
        quote("abc", vec![code("xyz"), para("child")]),
        table(),
        quote("end", vec![para("inside"), para("outside")]),
    ];
    let d = doc(source.clone());
    assert_eq!(d.state().export_blocks(), source);
    let a = root(&d, 0);
    let z = root(&d, 2);
    let child = d.state().child(Owner(a), 0).unwrap();
    let inside = d.state().child(Owner(z), 0).unwrap();
    assert_eq!(
        d.state()
            .extract_selection(&DocSelection::Blocks(vec![z, child, a, a]))
            .unwrap(),
        DocSlice::Blocks(vec![source[0].clone(), source[2].clone()])
    );
    let read = |a, b| {
        d.state()
            .extract_selection(&DocSelection::Text(a, b))
            .unwrap()
    };
    let cross = read(point(inside, 2), point(child, 1));
    assert_eq!(
        cross.as_blocks().unwrap(),
        &[
            code("yz"),
            para("child"),
            table(),
            quote("end", vec![para("in")])
        ]
    );
    assert_eq!(
        read(point(a, 1), point(child, 2)).as_blocks().unwrap(),
        &[quote("bc", vec![code("xy")])]
    );
    assert_eq!(
        read(point(cell(&d, 1, 1), 1), point(z, 1)).plain_text(),
        "d\ne"
    );
    assert_eq!(
        read(point(a, 2), point(cell(&d, 1, 0), 1)).plain_text(),
        "c\nxyz\nchild\na"
    );
}
#[test]
fn partial_table_never_copies_unselected_corners() {
    let d = doc(vec![Block::table(vec![
        vec!["private", "bc"],
        vec!["de", "private"],
    ])]);
    let a = d.state().editable_at(1).unwrap().id();
    let b = d.state().editable_at(2).unwrap().id();
    let slice = d
        .state()
        .extract_selection(&DocSelection::Text(point(b, 1), point(a, 1)))
        .unwrap();
    assert_eq!(slice.plain_text(), "c\nd");
    assert_eq!(
        slice.as_blocks().unwrap(),
        &[Block::table(vec![vec!["", "c"], vec!["d", ""]])]
    );
}

#[cfg(feature = "html")]
#[test]
fn html_semantics_colors_and_grids() {
    let limits = DecodeLimits::default();
    let input = r##"<!doctype html><?xml?><section><h4>H</h4><p><strong>A<em>B</em></strong><br><u>C</u><del>D</del><code>E</code><span style="color:#abc;background-color:rgb(2, 3,255)">F</span></p><ol start="7"><li>a</li><li>b</li></ol><ul><li data-checked="false">off</li><li><input type=checkbox checked>on</li></ul><details open><summary>toggle</summary><p>more</p></details><aside data-callout-tone="tip">hint</aside><pre><code class="foo language-rs">a &lt; b
</code></pre><hr><table><thead><tr><th>x<th>y</tr></thead><tbody><tr><td>z</td></tr></tbody></table></section>"##;
    let blocks = import_html(input, limits).unwrap();
    assert_eq!(blocks.len(), 11);
    assert_eq!(blocks[0].kind, BlockKind::Heading { level: 4 });
    assert_eq!(blocks[1].content.text(), "AB\nCDEF");
    assert_eq!(
        blocks[1].content.marks().spans()[5..],
        [
            MarkSpan::new(6..7, MarkKind::TextColor(0xaabbccff)),
            MarkSpan::new(6..7, MarkKind::Highlight(0x0203ffff))
        ]
    );
    assert_eq!(blocks[3].kind, BlockKind::OrderedListItem { start: 8 });
    assert_eq!(blocks[4].kind, BlockKind::TaskListItem { checked: false });
    assert_eq!(blocks[5].kind, BlockKind::TaskListItem { checked: true });
    assert_eq!(
        blocks[6],
        Block::new(BlockKind::Toggle { collapsed: false }, "toggle")
            .with_children(vec![para("more")])
    );
    assert_eq!(blocks[8], code("a < b\n"));
    assert_eq!(
        blocks[10],
        Block::table(vec![vec!["x", "y"], vec!["z", ""]])
    );
    let html = export_html(doc(blocks.clone()).state());
    assert_eq!(import_html(&html, limits).unwrap(), blocks);
    assert!(
        import_html("<table><tr></tr></table>", limits)
            .unwrap()
            .is_empty()
    );
}
#[cfg(feature = "html")]
#[test]
fn html_entities_non_content_and_attribute_filtering() {
    let limits = DecodeLimits::default();
    let mut input = String::from("<div><!--hidden-->");
    for tag in [
        "script", "style", "noscript", "template", "iframe", "object", "svg", "math",
    ] {
        input.push_str(&format!("<{tag}><b>hidden</b></{tag}>"))
    }
    input.push_str("<embed src='none'><p onclick='bad()'><a href='jav&#x61;script:bad'>label</a>&amp;&lt;&gt;&quot;&apos;&nbsp;&#x1f30d;&#65;&#0;&#xD800;</p></div>");
    let slice = DocSlice::from_html(&input, limits).unwrap();
    assert_eq!(slice, DocSlice::text("label&<>\"'\u{a0}🌍A��"));
    assert_eq!(
        DocSlice::from_html(&slice.to_html(), limits).unwrap(),
        slice
    );
    for bad in [
        "red",
        "#abcd",
        "#1234567",
        "rgb(256,2,3)",
        "rgb(1,2,3,4)",
        "url(a)",
    ] {
        assert_eq!(
            DocSlice::from_html(&format!("<span style='color:{bad}'>a</span>"), limits).unwrap(),
            DocSlice::text("a")
        );
    }
}
#[cfg(feature = "markdown")]
#[test]
fn markdown_roundtrip_and_containers() {
    let limits = DecodeLimits::default();
    let input = "# Title\n\n> first\n>\n> more\n\n3. item\n   - [x] child\n\n~~strike~~ and **bold** and *em* and `x`  \nline\nsoft\n\n---\n\n|a|b|\n|---|---|\n|c|d|\n\n````rs\na```b\n````";
    let blocks = import_markdown(input, limits).unwrap();
    assert_eq!(blocks[1], quote("first", vec![para("more")]));
    assert_eq!(blocks[2].kind, BlockKind::OrderedListItem { start: 3 });
    assert_eq!(
        blocks[2].children[0].kind,
        BlockKind::TaskListItem { checked: true }
    );
    assert_eq!(
        blocks[3].content.text(),
        "strike and bold and em and x\nline soft"
    );
    assert_eq!(blocks[3].content.marks().spans().len(), 4);
    assert_eq!(
        blocks[5],
        Block::table(vec![vec!["a", "b"], vec!["c", "d"]])
    );
    assert_eq!(blocks[6], code("a```b"));
    let md = export_markdown(doc(blocks.clone()).state());
    assert!(md.contains("````rs"));
    assert_eq!(import_markdown(&md, limits).unwrap(), blocks, "{md}");
    let plain = DocSlice::text("# *escaped* [a](b) `c` ~d~ <tag> &amp; \\!");
    assert_eq!(
        DocSlice::from_markdown(&plain.to_markdown(), limits).unwrap(),
        plain
    );
}
#[cfg(any(feature = "html", feature = "markdown"))]
#[test]
fn bounded_import_and_link_policy() {
    let check = |parse: fn(&str, DecodeLimits) -> Result<Vec<Block>, DocError>,
                 docs: &str,
                 link: fn(&str) -> String| {
        let mut limits = DecodeLimits::default();
        for (url, ok) in [
            ("https://e", true),
            ("HTTP://e", true),
            ("mailto:a", true),
            ("/x:y", true),
            ("../x", true),
            ("./x", true),
            ("#a", true),
            ("path?x:y", true),
            ("javascript:foo", false),
            ("data:x", false),
            ("VbScript:x", false),
        ] {
            let blocks = parse(&link(url), limits).unwrap();
            assert_eq!(blocks[0].content.text(), "a");
            assert_eq!(!blocks[0].content.marks().spans().is_empty(), ok, "{url}");
        }
        limits.max_bytes = docs.len() - 1;
        assert_eq!(parse(docs, limits), Err(DocError::Clipboard));
        limits.max_bytes = docs.len();
        limits.max_blocks = 1;
        assert_eq!(parse(docs, limits), Err(DocError::Clipboard));
        limits.max_blocks = 2;
        assert_eq!(parse(docs, limits).unwrap().len(), 2);
    };
    #[cfg(feature = "html")]
    check(import_html, "<p>a</p><p>b</p>", |s| {
        format!("<a href=' {s} '>a</a>")
    });
    #[cfg(feature = "markdown")]
    check(import_markdown, "a\n\nb", |s| format!("[a]({s})"));
}

#[cfg(feature = "html")]
#[test]
fn raw_text_is_discarded_and_embed_is_void() {
    let input = "<p>one<script>if(x<y) { '</div>' }</SCRIPT><embed><i>x</i></embed>two<style>a<b</style><a href=https://example.com/>three</a></p>";
    let blocks = import_html(input, DecodeLimits::default()).unwrap();
    assert_eq!(blocks[0].content.text(), "onextwothree");
    assert_eq!(
        blocks[0].content.marks().spans(),
        [
            MarkSpan::new(3..4, MarkKind::Italic),
            MarkSpan::new(7..12, MarkKind::Link("https://example.com/".into()))
        ]
    );
}
#[cfg(any(feature = "html", feature = "markdown"))]
#[test]
fn nested_import_budget_and_stack() {
    let run = || {
        let mut limits = DecodeLimits::default();
        for depth in [1, 2, 3, 16] {
            limits.max_depth = depth;
            let validate = |blocks: Vec<Block>| {
                let mut schema = DocumentSchema::default();
                schema.max_depth = depth;
                let state = DocState::new(DocumentId(NonZeroU64::MIN), schema, blocks).unwrap();
                assert!(state.native_text().to_string().contains("kept"));
            };
            #[cfg(feature = "html")]
            {
                validate(import_html(&format!("{}<ul><li>first<h1>header</h1><table><tr><td>kept</td></tr></table></li></ul>{}","<div>".repeat(500),"</div>".repeat(500)),limits).unwrap());
                validate(
                    import_html(
                        &format!(
                            "{}kept{}",
                            "<blockquote>".repeat(200),
                            "</blockquote>".repeat(200)
                        ),
                        limits,
                    )
                    .unwrap(),
                );
            }
            #[cfg(feature = "markdown")]
            {
                validate(import_markdown(&format!("{} kept", ">".repeat(200)), limits).unwrap());
                validate(
                    import_markdown("- first\n\n  |a|b|\n  |---|---|\n  |kept|x|", limits).unwrap(),
                );
            }
        }
    };
    #[cfg(target_arch = "wasm32")]
    run();
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}
#[cfg(feature = "html")]
#[test]
fn grid_padding_counts_toward_record_limit() {
    let mut limits = DecodeLimits::default();
    let input = "<table><tr><td>a<td>b<tr><td>c</table>";
    limits.max_blocks = 6;
    assert_eq!(import_html(input, limits), Err(DocError::Clipboard));
    limits.max_blocks = 7;
    assert_eq!(
        import_html(input, limits).unwrap(),
        [Block::table(vec![vec!["a", "b"], vec!["c", ""]])]
    );
}

#[cfg(feature = "serde")]
#[test]
fn open_edges_round_trip_directed_ranges_and_preserve_shells() {
    let mut marked = para("");
    marked.content = InlineContent::from_parts(
        "a\u{fffc}b",
        vec![(1, InlineObject::default())],
        vec![MarkSpan::new(0..5, MarkKind::Bold)],
    )
    .unwrap();
    for blocks in [
        vec![para("ab"), para("cd")],
        vec![marked.clone(), para("cd")],
        vec![quote("ab", vec![marked.clone(), para("cd")])],
        vec![
            quote("ab", vec![marked.clone()]),
            quote("cd", vec![para("ef")]),
        ],
    ] {
        for reverse in [false, true] {
            let mut d = doc(blocks.clone());
            let a = point(d.state().editable_at(0).unwrap().id(), 1);
            let b = point(
                d.state()
                    .editable_at(d.state().editable_count() - 1)
                    .unwrap()
                    .id(),
                1,
            );
            let sel = if reverse {
                DocSelection::Text(b, a)
            } else {
                DocSelection::Text(a, b)
            };
            let slice = d.state().extract_selection(&sel).unwrap();
            let decoded = DocSlice::decode(&slice.encode().unwrap(), Default::default()).unwrap();
            assert_eq!(decoded.open_edges(), (true, true));
            d.replace_selection(sel, decoded).unwrap();
            assert_eq!(d.state().export_blocks(), blocks);
            assert!(d.undo().unwrap());
            assert_eq!(d.state().export_blocks(), blocks);
            assert!(d.redo().unwrap());
            assert_eq!(d.state().export_blocks(), blocks);
            assert!(d.state().block_by_id(b.block()).is_ok());
        }
    }
}
#[test]
fn open_edges_merge_into_different_selections() {
    let source = doc(vec![para("ab"), para("cd")]);
    let slice = source
        .state()
        .extract_selection(&DocSelection::Text(
            point(root(&source, 0), 1),
            point(root(&source, 1), 1),
        ))
        .unwrap();
    for blocks in [
        vec![para("xy")],
        vec![para("x0"), para("middle"), para("0y")],
    ] {
        let mut d = doc(blocks);
        let a = point(root(&d, 0), 1);
        let b = point(
            d.state()
                .editable_at(d.state().editable_count() - 1)
                .unwrap()
                .id(),
            1,
        );
        d.replace_selection(DocSelection::Text(a, b), slice.clone())
            .unwrap();
        assert_eq!(d.state().export_blocks(), [para("xb"), para("cy")]);
    }
}
#[test]
fn selected_empty_cells_are_real_separators() {
    let d = doc(vec![Block::table(vec![
        vec!["private", ""],
        vec!["", "private"],
    ])]);
    let p = |i| point(d.state().editable_at(i).unwrap().id(), 0);
    let s = d
        .state()
        .extract_selection(&DocSelection::Text(p(1), p(2)))
        .unwrap();
    assert_eq!(s.plain_text(), "\n");
    #[cfg(feature = "serde")]
    assert_eq!(
        DocSlice::decode(&s.encode().unwrap(), Default::default())
            .unwrap()
            .plain_text(),
        "\n"
    );
}
#[cfg(feature = "html")]
#[test]
fn inline_spaces_survive_but_structural_indentation_does_not() {
    let b=import_html("<ul>\n<li><b>hello</b> <i>world</i></li>\n</ul><embed><p><b>hello</b>\n<i>world</i></p></embed><pre>  a\n b</pre>",Default::default()).unwrap();
    assert_eq!(b.len(), 3);
    for block in &b[..2] {
        assert_eq!(block.content.text(), "hello world");
        assert_eq!(
            block.content.marks().spans(),
            [
                MarkSpan::new(0..5, MarkKind::Bold),
                MarkSpan::new(6..11, MarkKind::Italic)
            ]
        );
    }
    assert_eq!(b[2].content.text(), "  a\n b");
}
#[cfg(feature = "markdown")]
#[test]
fn code_is_literal_and_ordered_ordinals_can_restart() {
    let mut block = para("");
    block.content = InlineContent::from_parts(
        "abc",
        vec![],
        vec![
            MarkSpan::new(0..3, MarkKind::Code),
            MarkSpan::new(1..2, MarkKind::Bold),
        ],
    )
    .unwrap();
    let exported = export_blocks_markdown(&[block]);
    assert_eq!(exported, "`abc`");
    let parsed = import_markdown(&exported, Default::default()).unwrap();
    assert_eq!(parsed[0].content.text(), "abc");
    assert_eq!(
        parsed[0].content.marks().spans(),
        [MarkSpan::new(0..3, MarkKind::Code)]
    );
    let flow =
        [2, 3, 7, 8, 1].map(|start| Block::new(BlockKind::OrderedListItem { start }, "item"));
    assert_eq!(
        import_markdown(&export_blocks_markdown(&flow), Default::default()).unwrap(),
        flow
    );
}

#[cfg(feature = "serde")]
#[test]
fn aligned_fragments_preserve_ids_and_directed_history() {
    let grid = || Block::table(vec![vec!["ab", "cd", "ef"], vec!["gh", "ij", "kl"]]);
    let divider = || Block::new(BlockKind::Divider, "");
    let host = || {
        Block::new(
            BlockKind::CustomHostBlock {
                kind: "chip".into(),
                payload: vec![42],
            },
            "",
        )
    };
    let mut bold = para("cd");
    bold.content =
        InlineContent::from_parts("cd", vec![], vec![MarkSpan::new(0..1, MarkKind::Bold)]).unwrap();
    for (blocks, i, j, from, to) in [
        (vec![para("ab"), table()], 0, 1, 1, 1),
        (vec![table(), para("ab")], 1, 2, 1, 1),
        (vec![grid()], 1, 2, 1, 1),
        (vec![grid()], 2, 3, 1, 1),
        (vec![grid(), para("xx"), grid()], 1, 10, 1, 1),
        (vec![quote("ab", vec![grid()])], 0, 4, 1, 1),
        (vec![quote("ab", vec![para("cd")]), divider()], 0, 2, 1, 1),
        (vec![quote("ab", vec![para("cd")]), divider()], 0, 2, 1, 0),
        (vec![host(), grid()], 0, 4, 0, 1),
        (vec![host(), para("ab"), divider()], 0, 2, 1, 0),
        (vec![grid(), host()], 2, 6, 1, 1),
        (vec![code("ab"), bold], 0, 1, 1, 1),
    ] {
        for reverse in [false, true] {
            let mut d = doc(blocks.clone());
            let before = d.snapshot();
            let a = point(before.editable_at(i).unwrap().id(), from);
            let b = point(before.editable_at(j).unwrap().id(), to);
            let sel = if reverse {
                DocSelection::Text(b, a)
            } else {
                DocSelection::Text(a, b)
            };
            let slice = before.extract_selection(&sel).unwrap();
            let decoded = DocSlice::decode(&slice.encode().unwrap(), Default::default()).unwrap();
            assert_eq!(decoded, slice);
            let check = |d: &RichDocument| {
                assert_eq!(d.state().export_blocks(), blocks);
                for rank in 0..before.total_blocks() {
                    assert_eq!(d.state().block_at_rank(rank), before.block_at_rank(rank));
                }
            };
            let c = d.replace_selection(sel.clone(), decoded).unwrap();
            assert_eq!(c.caret(), Some(b));
            check(&d);
            assert!(d.undo().unwrap());
            assert_eq!(d.selection(), Some(&sel));
            check(&d);
            assert!(d.redo().unwrap());
            check(&d);
        }
    }
}

#[cfg(feature = "serde")]
#[test]
fn aligned_grid_replaces_only_covered_text() {
    let mut d = doc(vec![Block::table(vec![
        vec!["left", "ab"],
        vec!["cd", "right"],
    ])]);
    let p = |i| point(d.state().editable_at(i).unwrap().id(), 1);
    let sel = DocSelection::Text(p(1), p(2));
    let mut slice = d.state().extract_selection(&sel).unwrap();
    let DocSlice::Fragment(blocks, _) = &mut slice else {
        panic!()
    };
    let rows = &mut blocks[0].children;
    rows[0].children[1].content = InlineContent::plain("X");
    rows[1].children[0].content = InlineContent::plain("YZ");
    let before = d.snapshot();
    d.replace_selection(
        sel,
        DocSlice::decode(&slice.encode().unwrap(), Default::default()).unwrap(),
    )
    .unwrap();
    assert_eq!(txt(&d), "left\naX\nYZd\nright");
    for i in [0, 3] {
        let n = before.editable_at(i).unwrap();
        assert_eq!(
            d.state().block_by_id(n.id()).unwrap().content_stamp(),
            n.content_stamp()
        );
    }
    assert!(d.undo().unwrap());
    assert_eq!(txt(&d), "left\nab\ncd\nright");
    assert!(d.redo().unwrap());
    assert_eq!(txt(&d), "left\naX\nYZd\nright");
}

#[cfg(feature = "serde")]
#[test]
fn malformed_edges_are_rejected_in_both_directions() {
    let reject = |blocks: Vec<Block>, edges: serde_json::Value| {
        let bytes = DocSlice::Blocks(blocks.clone()).encode().unwrap();
        let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        wire["version"] = 2.into();
        wire["edges"] = edges.clone();
        assert_eq!(
            DocSlice::decode(&serde_json::to_vec(&wire).unwrap(), Default::default()),
            Err(DocError::Clipboard)
        );
        let bad = DocSlice::Fragment(blocks, serde_json::from_value(edges).unwrap());
        assert_eq!(bad.encode(), Err(DocError::Clipboard));
    };
    let edges = |open_start: bool, open_end: bool, leading_cells: usize, trailing_cells: usize| {
        serde_json::json!({
            "open_start":open_start,"open_end":open_end,"leading_cells":leading_cells,"trailing_cells":trailing_cells
        })
    };
    reject(vec![para("a"), table()], edges(true, false, 1, 0));
    reject(vec![table(), para("b")], edges(false, true, 0, 1));
    reject(
        vec![Block::new(BlockKind::Divider, ""), para("b")],
        edges(true, true, 0, 0),
    );
    reject(vec![para("a"), table()], edges(true, true, 0, 0));
    reject(vec![para("a"), para("b")], edges(false, true, 0, 0));
    reject(vec![para("a"), para("b")], edges(true, false, 0, 0));
    for (left, right) in [(2, 0), (0, 2), (usize::MAX, 0), (0, usize::MAX)] {
        reject(
            vec![Block::table(vec![vec!["", ""], vec!["", ""]])],
            edges(false, false, left, right),
        );
    }
    for (left, right) in [(1, 0), (0, 1)] {
        reject(
            vec![Block::table(vec![vec!["a", "b"], vec!["c", "d"]])],
            edges(false, false, left, right),
        );
    }
}

#[cfg(feature = "markdown")]
#[test]
fn markdown_keeps_marks_enclosing_inline_code() {
    for input in ["**a `b` c**", "[`x`](https://example.org)"] {
        let blocks = import_markdown(input, Default::default()).unwrap();
        assert_eq!(blocks[0].content.marks().spans().len(), 2);
        let exported = export_blocks_markdown(&blocks);
        assert_eq!(
            import_markdown(&exported, Default::default()).unwrap(),
            blocks,
            "{exported}"
        );
    }
}

#[cfg(feature = "serde")]
#[test]
fn a_single_covered_cell_can_merge_but_closed_blocks_still_hit_the_table_wall() {
    let source = doc(vec![Block::new(BlockKind::Divider, ""), table()]);
    let range = DocSelection::Text(point(root(&source, 0), 1), point(cell(&source, 1, 0), 1));
    let fragment = source.state().extract_selection(&range).unwrap();
    let decoded = DocSlice::decode(&fragment.encode().unwrap(), Default::default()).unwrap();
    let mut d = doc(vec![table()]);
    let id = cell(&d, 0, 0);
    let sel = DocSelection::Text(point(id, 1), point(id, 2));
    let closed = DocSlice::Blocks(decoded.as_blocks().unwrap().to_vec());
    assert_eq!(
        d.replace_selection(sel.clone(), closed).unwrap_err(),
        DocError::Schema
    );
    d.replace_selection(sel, decoded).unwrap();
    assert_eq!(d.state().block_by_id(id).unwrap().text(), "aa");
    assert_eq!(txt(&d), "aa\ncd");
    assert!(d.undo().unwrap());
    assert_eq!(txt(&d), "ab\ncd");
    assert!(d.redo().unwrap());
    assert_eq!(txt(&d), "aa\ncd");
}
