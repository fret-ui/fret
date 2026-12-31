#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]
use TextInputRequest::*;
use fret_core::{
    FocusMode, NodeKind, NodeStyle, Rect, SeatId, UiTree,
    text::{TextLayoutCache, Utf16Range, target::*},
};
use fret_host::{
    HostApp, SurfaceId, TextSurfaceHostBridge,
    a11y::{Accessibility, GraftTarget},
    session::HostedSurface,
};
use fret_rich_doc::*;
use fret_rich_editor::*;
struct Host {
    ui: HostedSurface,
    bridge: TextSurfaceHostBridge,
    v: RichEditorView,
    cache: TextLayoutCache,
}
fn para(s: &str) -> Block {
    Block::new(BlockKind::Paragraph, s)
}
const VIEW: Rect = Rect::new(0., 0., 360., 64.);
struct App<'a> {
    v: &'a mut RichEditorView,
    bridge: &'a mut TextSurfaceHostBridge,
}
impl HostApp for App<'_> {
    fn custom_text_input(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        node: fret_core::NodeId,
        request: TextInputRequest,
    ) -> Result<TextInputOutcome, TextInputError> {
        assert_eq!(node, self.bridge.node());
        self.bridge.apply_input(self.v, request)
    }
    fn sync_custom_ime(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        cache: &mut TextLayoutCache,
    ) {
        self.v.prepare_frame(VIEW, cache);
        let y = self.v.scroll_y();
        self.bridge.sync_ime(ui, self.v, (0., y));
    }
}
impl Host {
    fn new(blocks: Vec<Block>) -> Self {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let node = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
            )
            .unwrap();
        tree.set_focus(Some(node));
        let mut bridge = TextSurfaceHostBridge::new(node);
        bridge.mount(&mut tree);
        use fret_core::layout::{LayoutPass, ViewportMetrics};
        tree.layout(LayoutPass::new(ViewportMetrics::new([
            VIEW.width,
            VIEW.height,
        ])));
        let doc = RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            blocks,
        )
        .unwrap();
        let mut v = RichEditorView::new(doc, Default::default(), Default::default());
        v.attach_input(TextTargetStamp::new(3, 1, tree.seat_stamp(SeatId::PRIMARY)));
        bridge.sync_focus(&mut tree, root, &mut v);
        Self {
            ui: HostedSurface::new(tree, Default::default(), Default::default(), root),
            bridge,
            v,
            cache: {
                let mut c = TextLayoutCache::default();
                c.register_font_bytes(include_bytes!(
                    "../../../registries/fret-ui-app/fonts/InterVariable.ttf"
                ));
                c
            },
        }
    }
    fn sync(&mut self) {
        App {
            v: &mut self.v,
            bridge: &mut self.bridge,
        }
        .sync_custom_ime(SurfaceId::ROOT, &mut self.ui, &mut self.cache);
    }
    fn public(&self) -> PublicTextInputProjection {
        let TextInputProjection::Public(p) = self.v.input_projection() else {
            panic!()
        };
        p
    }
    fn point(&self, index: u64, offset: usize) -> DocPoint {
        DocPoint::new(self.v.state().editable_at(index).unwrap().id(), offset)
    }
    fn stamp(&self) -> TextInputStamp {
        self.v.input_status().stamp()
    }
    fn apply(&mut self, r: TextInputRequest) -> Result<TextInputOutcome, TextInputError> {
        let node = self.bridge.node();
        App {
            v: &mut self.v,
            bridge: &mut self.bridge,
        }
        .custom_text_input(SurfaceId::ROOT, &mut self.ui, node, r)
    }
    fn mark(&mut self, text: &str, r: Option<Utf16Range>) {
        let s = self.stamp();
        self.apply(SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: r,
            text: text.into(),
            relative_selection_utf16: [text.encode_utf16().count(); 2],
            clauses: vec![],
        })
        .unwrap();
    }
    fn delete(&mut self) -> Result<TextInputOutcome, TextInputError> {
        let s = self.stamp();
        self.apply(DeleteSurrounding {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            before_bytes: 1,
            after_bytes: 0,
        })
    }
    fn runs(&self) -> Vec<(String, u64)> {
        let mut v = vec![];
        self.v
            .visit_a11y_runs(&mut |r| v.push((r.text().into(), r.run_key())));
        v
    }
}
#[test]
fn directed_cross_block_mark_and_cancel() {
    let mut h = Host::new(vec![para("abc"), para("def")]);
    let (a, b) = (h.point(1, 2), h.point(0, 1));
    h.v.set_selection(a, b).unwrap();
    h.sync();
    let rev = h.stamp().content.doc_rev;
    h.mark("x", None);
    h.sync();
    assert_eq!(h.public().text(), "axf");
    h.mark("你好", None);
    assert_eq!(h.stamp().content.doc_rev, rev);
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    assert_eq!(h.v.selection(), Some([a, b]));
    assert_eq!(h.public().text(), "abc\ndef");
    assert!(!h.v.is_composing());
    assert_eq!(h.stamp().content.doc_rev, rev)
}
#[test]
fn wayland_byte_limits_and_truncation() {
    for size in [3999, 4000, 102400] {
        let mut h = Host::new(vec![para("a"), para(&"x".repeat(size - 2))]);
        h.v.set_selection(h.point(0, 0), h.point(1, size - 2))
            .unwrap();
        let w = h.v.native_window().unwrap();
        assert_eq!(w.selection_truncated(), size > 3999);
        let p = h.public();
        assert_eq!(p.text().len(), 3999);
        assert!(p.covers_document_end());
        assert_eq!(p.committed_target(), Utf16Range::new(0, size));
        if size > 3999 {
            assert_eq!(h.delete(), Err(TextInputError::OutOfWindow));
            let rev = h.stamp().content.doc_rev;
            h.mark("文", None);
            assert_eq!(h.public().text(), "文");
            assert_eq!(h.stamp().content.doc_rev, rev);
            h.apply(CancelComposition {
                expected: h.stamp(),
            })
            .unwrap();
            assert!(h.v.native_window().unwrap().selection_truncated())
        }
    }
}
#[test]
fn appkit_explicit_ranges_and_splice_seams() {
    let mut h = Host::new(vec![para("abcdef")]);
    let (a, b) = (h.point(0, 4), h.point(0, 3));
    h.v.set_selection(a, b).unwrap();
    h.mark("XYZ", Some(Utf16Range::new(0, 2)));
    assert_eq!(h.public().text(), "XYZcdef");
    assert_eq!(h.public().committed_target(), Utf16Range::new(0, 2));
    let r = TextInputRequest::replace_range(h.stamp(), Utf16Range::new(2, 4), "bad", None);
    assert_eq!(h.apply(r), Err(TextInputError::InvalidBoundary));
    h.mark("Q", Some(Utf16Range::new(0, 3)));
    assert_eq!(h.public().text(), "Qcdef");
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    assert_eq!(h.v.selection(), Some([a, b]));
    h.mark("XYZ", Some(Utf16Range::new(0, 2)));
    h.apply(TextInputRequest::replace_range(
        h.stamp(),
        Utf16Range::new(4, 6),
        "!",
        Some([3, 1]),
    ))
    .unwrap();
    assert_eq!(h.public().text(), "abc!f");
    assert_eq!(h.public().selection_utf16(), [3, 1]);
    assert!(!h.v.is_composing());
    h.mark("X", None);
    h.apply(ClearMarkedText {
        expected: h.stamp(),
    })
    .unwrap();
    assert_eq!(
        h.public().composition_state(),
        TextCompositionState::AwaitingCommit
    );
    h.apply(InsertText {
        expected: h.stamp(),
        text: "XX".into(),
    })
    .unwrap();
    assert_eq!(h.public().text(), "aXX!f");
}
#[test]
fn stream_isolation() {
    for commit in [true, false] {
        for code in [true, false] {
            let mut h = Host::new(vec![
                if code {
                    Block::new(
                        BlockKind::CodeBlock {
                            language: "rust".into(),
                        },
                        "abc",
                    )
                } else {
                    para("abc")
                },
                para("tail"),
            ]);
            h.sync();
            h.mark("pre", None);
            let stamp = h.stamp();
            h.v.queue_or_apply_stream_steps(vec![Step::text(h.point(1, 4).block(), 4..4, "!")])
                .unwrap();
            assert_eq!(stamp, h.stamp());
            assert_eq!(h.public().text(), "preabc\ntail");
            h.apply(if commit {
                CommitComposition {
                    expected: stamp,
                    text: "ok".into(),
                }
            } else {
                CancelComposition { expected: stamp }
            })
            .unwrap();
            if !commit {
                assert_eq!(h.stamp().content.doc_rev, stamp.content.doc_rev);
                assert_eq!(h.public().text(), "abc\ntail");
                h.sync();
            }
            h.v.flush_pending_stream();
            assert_eq!(
                h.public().text(),
                if commit { "okabc\ntail!" } else { "abc\ntail!" }
            );
            assert!(h.v.take_stream_error().is_none());
            assert!(!h.v.is_composing());
        }
    }
}
#[test]
fn table_preedit_remeasures_and_preserves_anchor() {
    let mut h = Host::new(vec![
        Block::table(vec![vec!["left", "right"]]),
        para("anchor"),
        para("below"),
        para("last"),
    ]);
    let cell = h.point(1, 0);
    h.v.set_selection(cell, cell).unwrap();
    h.sync();
    h.v.jump_to_row(1);
    h.sync();
    let anchor = h.v.reading_anchor();
    let initial = h.v.query().table_cell_rect(cell.block()).unwrap().height;
    for cancel in [true, false] {
        h.mark(&"long text ".repeat(30), None);
        h.sync();
        assert!(h.v.query().table_cell_rect(cell.block()).unwrap().height > initial);
        assert_eq!(h.v.reading_anchor(), anchor);
        h.apply(if cancel {
            CancelComposition {
                expected: h.stamp(),
            }
        } else {
            UnmarkText {
                expected: h.stamp(),
            }
        })
        .unwrap();
        h.sync();
        assert_eq!(h.v.reading_anchor(), anchor);
        assert_eq!(
            h.v.query().table_cell_rect(cell.block()).unwrap().height == initial,
            cancel
        )
    }
}
#[test]
fn live_accesskit_tokens() {
    use accesskit::TreeId;
    let mut h = Host::new(vec![para("A"), para("B"), para("C"), para("D")]);
    h.sync();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    bridge.begin_custom_text_publish(&h.ui.tree, h.ui.root, TreeId::ROOT);
    h.bridge
        .publish(&h.ui.tree, &mut bridge, &h.v, (0., 0.))
        .unwrap();
    bridge.finish_custom_text_publish();
    let mut updates = bridge.update(
        &h.ui.tree,
        h.ui.root,
        &mut h.cache,
        GraftTarget {
            tree_id: TreeId::ROOT,
            scale: 1.,
        },
    );
    let parent = bridge.published_id(h.bridge.node()).unwrap();
    let b_node = updates[0]
        .nodes
        .iter()
        .find(|(id, _)| *id == parent)
        .unwrap()
        .1
        .children()[1];
    let tree = accesskit_consumer::Tree::new(updates.remove(0), true);
    assert!(tree.state().focus().is_some());
    let runs = h.runs();
    assert_eq!(runs.len(), 2);
    let (a, b) = (runs[0].1, runs[1].1);
    let old = h.v.a11y_meta().action_incarnation();
    let select = |id, expected_action_incarnation| TextA11yAction::SetSelection {
        expected_action_incarnation,
        selection: TextA11ySelection::new((id, 0), (id, 1)),
    };
    h.v.jump_to_row(1);
    h.sync();
    assert_eq!(h.runs()[0], ("B".into(), b));
    assert!(h.v.apply_a11y_action(select(a, old)).is_err());
    bridge.begin_custom_text_publish(&h.ui.tree, h.ui.root, TreeId::ROOT);
    h.bridge
        .publish(&h.ui.tree, &mut bridge, &h.v, (0., h.v.scroll_y()))
        .unwrap();
    bridge.finish_custom_text_publish();
    let delta = bridge.update(
        &h.ui.tree,
        h.ui.root,
        &mut h.cache,
        GraftTarget {
            tree_id: TreeId::ROOT,
            scale: 1.,
        },
    );
    let next = delta
        .iter()
        .flat_map(|u| &u.nodes)
        .find(|(id, _)| *id == parent)
        .unwrap();
    assert_eq!(next.1.children()[0], b_node);
    let pos = |character_index| accesskit::TextPosition {
        node: b_node,
        character_index,
    };
    let req = accesskit::ActionRequest {
        target_node: parent,
        target_tree: TreeId::ROOT,
        action: accesskit::Action::SetTextSelection,
        data: Some(accesskit::ActionData::SetTextSelection(
            accesskit::TextSelection {
                anchor: pos(0),
                focus: pos(1),
            },
        )),
    };
    let fret_host::a11y::ActionResult::CustomText(node, action) =
        bridge.action(&mut h.ui.tree, req)
    else {
        panic!()
    };
    assert_eq!(node, h.bridge.node());
    h.bridge.accessibility(&mut h.v, action).unwrap();
    assert_eq!(h.v.selection(), Some([h.point(1, 0), h.point(1, 1)]));
    h.v.jump_to_row(0);
    h.sync();
    assert_ne!(h.runs()[0].1, a);
    let prior = h.v.a11y_meta().action_incarnation();
    h.v.insert_text("new").unwrap();
    h.sync();
    let live = h.v.a11y_meta().action_incarnation();
    assert_ne!(prior, live);
    assert_ne!(h.runs()[1].1, b);
    assert!(h.v.apply_a11y_action(select(b, live)).is_err());
    assert!(h.v.apply_a11y_action(select(h.runs()[1].1, prior)).is_err());
    h.v.set_protected(true);
    assert!(h.runs().is_empty());
    assert!(matches!(
        h.v.input_projection(),
        TextInputProjection::Protected(_)
    ));
}

#[test]
fn clipped_mark_and_joined_line_breaks() {
    let mut h = Host::new(vec![para("ab")]);
    let p = h.point(0, 1);
    h.v.set_selection(p, p).unwrap();
    let long = "👩‍🚀".repeat(500);
    h.mark(&long, None);
    let public = h.public();
    let mark = public.marked().unwrap();
    assert!(public.text().len() <= 3999);
    assert!(mark.clipped_start_byte().unwrap() > 0);
    assert!(public.marked_text().unwrap().starts_with("👩‍🚀"));
    assert_eq!(
        h.apply(TextInputRequest::replace_range(
            h.stamp(),
            mark.range(),
            "x",
            None
        )),
        Err(TextInputError::OutOfWindow)
    );
    h.apply(UnmarkText {
        expected: h.stamp(),
    })
    .unwrap();
    assert_eq!(
        h.v.state().editable_at(0).unwrap().text(),
        format!("a{long}b")
    );
    for (text, offset, pre, leading) in [("a\rb", 2, "\n", true), ("a\nb", 1, "\r", false)] {
        let mut h = Host::new(vec![para(text)]);
        let p = h.point(0, offset);
        h.v.set_selection(p, p).unwrap();
        h.mark(pre, None);
        let public = h.public();
        let marked = public.marked().unwrap();
        assert_eq!(public.marked_text(), Some("\r\n"));
        assert_eq!(marked.leading_cr(), leading);
        assert_eq!(marked.trailing_lf(), !leading);
        h.apply(TextInputRequest::replace_range(
            h.stamp(),
            marked.range(),
            "X",
            None,
        ))
        .unwrap();
        assert_eq!(h.public().text(), if leading { "a\rXb" } else { "aX\nb" })
    }
}
#[test]
fn same_block_tail_tracks_the_final_splice() {
    let mut h = Host::new(vec![para("tail")]);
    let id = h.point(0, 0).block();
    h.mark("pre", None);
    h.v.queue_or_apply_stream_steps(vec![Step::text(id, 4..4, "!")])
        .unwrap();
    h.apply(CommitComposition {
        expected: h.stamp(),
        text: "OK".into(),
    })
    .unwrap();
    h.v.flush_pending_stream();
    assert_eq!(h.public().text(), "OKtail!");
}
#[test]
fn surrounding_preserves_the_directed_selection() {
    let mut h = Host::new(vec![para("abcde")]);
    h.v.set_selection(h.point(0, 4), h.point(0, 1)).unwrap();
    let s = h.stamp();
    h.apply(DeleteSurrounding {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        before_bytes: 1,
        after_bytes: 1,
    })
    .unwrap();
    assert_eq!(h.public().text(), "bcd");
    assert_eq!(h.public().selection_utf16(), [3, 0]);
    h.v.undo().unwrap();
    assert_eq!(h.public().text(), "abcde");
}
#[test]
fn native_geometry_matches_the_visible_splice() {
    let mut h = Host::new(vec![para("abc"), para("def")]);
    h.sync();
    let r = Utf16Range::new(1, 6);
    let first = h.v.bounds_for_range(r).unwrap();
    assert_eq!(first.actual(), Utf16Range::new(1, 3));
    let all = h.v.union_bounds_for_range(r).unwrap();
    assert!(all.rect().height > first.rect().height);
    assert_eq!(all.actual(), r);
    h.mark("wide", Some(Utf16Range::new(0, 1)));
    h.sync();
    let rect = h.v.bounds_for_range(Utf16Range::new(2, 2)).unwrap().rect();
    assert_eq!(
        h.v.position_at_point([rect.x, rect.y + 3.])
            .unwrap()
            .offset_utf16(),
        2
    );
}

#[test]
fn code_tail_tracks_the_final_splice() {
    let mut h = Host::new(vec![Block::new(
        BlockKind::CodeBlock {
            language: "rust".into(),
        },
        "tail",
    )]);
    let id = h.point(0, 0).block();
    h.sync();
    h.mark("pre", None);
    let revision = h.stamp().content.doc_rev;
    for (len, chunk) in [(4, "!"), (5, "?")] {
        let changes = ChangeSet::from_edits(len, [TextEdit::insert(len, chunk)]).unwrap();
        h.v.queue_or_apply_stream_steps(vec![Step::ReplaceCodeText(id, changes)])
            .unwrap();
        assert_eq!(h.stamp().content.doc_rev, revision);
    }
    h.apply(CommitComposition {
        expected: h.stamp(),
        text: "OK".into(),
    })
    .unwrap();
    h.v.flush_pending_stream();
    assert_eq!(h.v.take_stream_error(), None);
    assert_eq!(h.public().text(), "OKtail!?");
    assert_eq!(h.v.mounted(id).unwrap().rope(), "OKtail!?");
    assert!(!h.v.has_pending_input());
}

#[test]
fn marked_text_preserves_uncovered_inline_objects() {
    let mut block = Block::default();
    block.content = InlineContent::from_parts(
        "ab\u{fffc}cd",
        vec![(2, InlineObject::default())],
        vec![MarkSpan::new(0..7, MarkKind::Bold)],
    )
    .unwrap();
    let mut h = Host::new(vec![block]);
    let id = h.point(0, 0).block();
    h.v.set_inline_size(id, 2, [40., 28.]);
    let chip = |h: &Host| {
        let mut boxes = vec![];
        h.v.query()
            .inline_boxes(id, |offset, rect| boxes.push((offset, rect)));
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].0, 2);
        assert_eq!(boxes[0].1.width, 40.);
        boxes[0].1.x
    };
    h.sync();
    let left = chip(&h);
    h.mark("document", Some(Utf16Range::new(0, 1)));
    h.sync();
    assert!(chip(&h) > left);
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    h.sync();
    assert_eq!(chip(&h), left);
}

#[test]
fn accesskit_identity_follows_meaning_across_reflow() {
    let mut h = Host::new(vec![para("one two three four five")]);
    h.sync();
    let runs = h.runs();
    let incarnation = h.v.a11y_meta().action_incarnation();
    h.v.prepare_frame(Rect::new(0., 0., 350., 64.), &mut h.cache);
    assert_eq!(h.runs(), runs);
    assert_eq!(h.v.a11y_meta().action_incarnation(), incarnation);
    h.v.prepare_frame(Rect::new(0., 0., 80., 64.), &mut h.cache);
    assert_ne!(h.runs()[0].1, runs[0].1);
    assert_ne!(h.v.a11y_meta().action_incarnation(), incarnation);
}

fn code(text: &str) -> Block {
    Block::new(
        BlockKind::CodeBlock {
            language: "rs".into(),
        },
        text,
    )
}
fn delete_sides(
    h: &mut Host,
    before_bytes: usize,
    after_bytes: usize,
) -> Result<TextInputOutcome, TextInputError> {
    let s = h.stamp();
    h.apply(DeleteSurrounding {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        before_bytes,
        after_bytes,
    })
}
#[test]
fn wayland_dependent_commit_precedes_one_deferred_flush() {
    let mut h = Host::new(vec![para("abtail")]);
    let p = h.point(0, 2);
    h.v.set_selection(p, p).unwrap();
    h.sync();
    // The protocol assertion runs everywhere. Linux also records the batch
    // through the actual Wayland adapter against the published excerpt.
    #[cfg(target_os = "linux")]
    let (pre, before_bytes, after_bytes, text) = {
        use fret_platform_linux::{
            LinuxImeAdapter, LinuxImeCapabilities, LinuxImeCommand as C, LinuxImeEvent as E,
        };
        let mut adapter = LinuxImeAdapter::default();
        let token = 1u64;
        adapter.enable(token, LinuxImeCapabilities::negotiate(true, false));
        adapter.handle(token, E::Enabled);
        let published = h.ui.custom_ime().unwrap().projection();
        assert!(adapter.publish(
            token,
            published.text().into(),
            published.local_selection_bytes()
        ));
        let Some(C::SetMarkedText { text: pre, .. }) =
            adapter.handle(token, E::Preedit("x".into(), None))
        else {
            panic!()
        };
        let Some(C::DeleteSurrounding {
            before_bytes,
            after_bytes,
        }) = adapter.handle(
            token,
            E::DeleteSurrounding {
                before_bytes: 1,
                after_bytes: 0,
            },
        )
        else {
            panic!()
        };
        let Some(C::Commit(text)) = adapter.handle(token, E::Commit("OK".into())) else {
            panic!()
        };
        (pre, before_bytes, after_bytes, text)
    };
    #[cfg(not(target_os = "linux"))]
    let (pre, before_bytes, after_bytes, text) = (String::from("x"), 1, 0, String::from("OK"));
    h.mark(&pre, None);
    h.sync();
    h.v.queue_or_apply_stream_steps(vec![
        Step::text(p.block(), 6..6, "!"),
        Step::text(p.block(), 7..7, "?"),
    ])
    .unwrap();
    let rev = h.stamp().content.doc_rev;
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    h.sync();
    assert_eq!(
        h.ui.custom_ime().unwrap().input_stamp().content.doc_rev,
        rev
    );
    assert_eq!(h.stamp().content.doc_rev, rev);
    delete_sides(&mut h, before_bytes, after_bytes).unwrap();
    h.sync();
    assert_eq!(
        h.ui.custom_ime().unwrap().input_stamp().content.doc_rev,
        rev + 1
    );
    assert_eq!(h.public().text(), "atail");
    assert_eq!(h.public().selection_utf16(), [1, 1]);
    h.apply(InsertText {
        expected: h.stamp(),
        text: text.as_str().into(),
    })
    .unwrap();
    assert_eq!(h.public().text(), "aOKtail");
    h.sync();
    assert_eq!(h.public().text(), "aOKtail");
    h.v.flush_pending_stream();
    h.sync();
    assert_eq!(h.public().text(), "aOKtail!?");
    assert_eq!(h.stamp().content.doc_rev, rev + 3);
    assert_eq!(h.v.take_stream_error(), None);
}
#[cfg(target_os = "macos")]
#[test]
fn appkit_shadow_replacement_batch() {
    use fret_platform_macos::{MacOsImeEvent as Event, MacOsShadowState};
    let mut h = Host::new(vec![para("a😀bc")]);
    h.sync();
    let mut m = MacOsShadowState::default();
    let token = [1, 2, 3, 4];
    assert!(m.publish(token, h.public().text(), [0, 0]));
    assert!(m.set_marked_text("ni".into(), 2..2, Some(1..3), vec![]));
    assert!(m.insert_text("你".into(), Some(1..3)));
    while let Some((t, e)) = m.pop_event() {
        assert_eq!(t, token);
        match e {
            Event::SetMarkedText {
                text,
                replacement_range,
                ..
            } => h.mark(
                &text,
                replacement_range.map(|r| Utf16Range::new(r.start, r.end)),
            ),
            Event::InsertText {
                text,
                replacement_range: Some(r),
                ..
            } => {
                h.apply(TextInputRequest::replace_range(
                    h.stamp(),
                    Utf16Range::new(r.start, r.end),
                    text.as_str(),
                    None,
                ))
                .unwrap();
            }
            _ => panic!("unexpected event {e:?}"),
        }
    }
    assert_eq!(h.public().text(), "a你bc");
}
#[cfg(target_os = "windows")]
#[test]
fn imm32_replacement_batch() {
    use fret_platform_windows::{Win32ImeEvent, attribute_clauses};
    let mut h = Host::new(vec![para("a你bc")]);
    h.sync();
    let s = h.stamp();
    for e in [
        Win32ImeEvent::Preedit {
            text: "do".into(),
            selection_utf16: Some([0, 2]),
            clauses: attribute_clauses("do", &[1, 1]),
        },
        Win32ImeEvent::Commit("读".into()),
    ] {
        match e {
            Win32ImeEvent::Preedit {
                text,
                selection_utf16: Some(sel),
                clauses,
            } => {
                let clauses = clauses
                    .into_iter()
                    .map(|(r, style)| {
                        assert_eq!(
                            style,
                            fret_platform_windows::PreeditClauseStyle::TargetSelected
                        );
                        PreeditClause::new(
                            Utf16Range::new(r.start, r.end),
                            PreeditClauseStyle::TargetSelected,
                            fret_core::text::TextDecorationStyle::Solid,
                        )
                    })
                    .collect();
                h.apply(SetMarkedText {
                    expected_target: s.target,
                    expected_content: s.content,
                    expected_composition: s.composition,
                    replace_range_utf16: Some(Utf16Range::new(2, 3)),
                    text: text.as_str().into(),
                    relative_selection_utf16: sel,
                    clauses,
                })
                .unwrap();
                h.sync();
                assert_eq!(h.public().marked_text(), Some("do"));
            }
            Win32ImeEvent::Commit(t) => {
                h.apply(CommitComposition {
                    expected: h.stamp(),
                    text: t.as_str().into(),
                })
                .unwrap();
            }
            _ => panic!(),
        }
    }
    assert_eq!(h.public().text(), "a你读c");
}
#[test]
fn stationary_ime_sync_and_stale_parent_action() {
    for block in [para("abc"), code("\tvalue")] {
        let mut h = Host::new(vec![block]);
        for marked in [false, true] {
            if marked {
                h.mark("X", None);
            }
            for _ in 0..4 {
                h.sync()
            }
            let stamp = h.stamp();
            let ptr = h.ui.custom_ime().unwrap().projection().text().as_ptr();
            let info = allocation_counter::measure(|| {
                for _ in 0..32 {
                    h.sync();
                    assert_eq!(h.stamp(), stamp);
                    assert_eq!(h.ui.custom_ime().unwrap().projection().text().as_ptr(), ptr)
                }
            });
            assert_eq!(
                info.bytes_total,
                0,
                "marked={marked}, code={}",
                h.v.mounted_count()
            );
        }
    }
    let mut h = Host::new(vec![para("abc")]);
    h.mark("X", None);
    h.sync();
    let expected_action_incarnation = h.v.a11y_meta().action_incarnation();
    h.apply(ClearMarkedText {
        expected: h.stamp(),
    })
    .unwrap();
    h.sync();
    let action = TextA11yAction::ReplaceSelectedText {
        expected_action_incarnation,
        text: "bad".into(),
    };
    assert_eq!(
        h.bridge.accessibility(&mut h.v, action),
        Err(TextInputError::StaleSession)
    );
    assert_eq!(h.public().text(), "abc");
}
#[test]
fn surrounding_deletes_are_atomic_across_leaves_and_grapheme_seams() {
    for block in [para("abcde"), code("abcde")] {
        let mut h = Host::new(vec![block]);
        h.sync();
        h.v.set_selection(h.point(0, 4), h.point(0, 1)).unwrap();
        delete_sides(&mut h, 1, 1).unwrap();
        assert_eq!(h.public().text(), "bcd");
        assert_eq!(h.public().selection_utf16(), [3, 0]);
        h.v.undo().unwrap();
        assert_eq!(h.public().selection_utf16(), [4, 1]);
        h.v.redo().unwrap();
        assert_eq!(h.public().selection_utf16(), [3, 0]);
    }
    let mut h = Host::new(vec![para("ab"), para("cd"), para("ef")]);
    h.v.set_selection(h.point(1, 2), h.point(1, 0)).unwrap();
    delete_sides(&mut h, 1, 1).unwrap();
    assert_eq!(h.public().text(), "abcdef");
    assert_eq!(h.public().selection_utf16(), [4, 2]);
    let mut h = Host::new(vec![Block::table(vec![vec!["ab", "cd"]])]);
    let p = h.point(1, 0);
    h.v.set_selection(p, p).unwrap();
    delete_sides(&mut h, 2, 1).unwrap();
    assert_eq!(h.public().text(), "a\nd");
    assert_eq!(h.v.state().editable_count(), 2);
    assert_eq!(h.v.selection(), Some([p, p]));
    for block in [para("e\r\u{301}"), code("e\r\u{301}")] {
        let mut h = Host::new(vec![block]);
        let p = h.point(0, 2);
        h.v.set_selection(p, p).unwrap();
        let before = h.stamp();
        assert_eq!(h.delete(), Err(TextInputError::InvalidBoundary));
        assert_eq!(before, h.stamp());
        assert!(!h.v.undo().unwrap());
    }
}

#[test]
fn empty_unmark_and_expanded_seams() {
    for (text, a, b) in [("abcd", 3, 1), ("a\rX\nb", 3, 2)] {
        let mut h = Host::new(vec![para(text)]);
        h.v.set_selection(h.point(0, a), h.point(0, b)).unwrap();
        let rev = h.stamp().content.doc_rev;
        h.mark("", None);
        if text.contains('\r') {
            let public = h.public();
            let mark = public.marked().unwrap();
            assert!(mark.leading_cr() && mark.trailing_lf());
        }
        h.apply(UnmarkText {
            expected: h.stamp(),
        })
        .unwrap();
        assert_eq!(h.public().text(), text);
        assert_eq!(h.public().selection_utf16(), [a, b]);
        assert_eq!(rev, h.stamp().content.doc_rev);
    }
    for (text, at, mark) in [("a\rb", 2, "\n"), ("a\nb", 1, "\r")] {
        let mut h = Host::new(vec![para(text)]);
        let p = h.point(0, at);
        h.v.set_selection(p, p).unwrap();
        h.mark(mark, None);
        for r in [
            Utf16Range::new(1, 2),
            Utf16Range::new(2, 3),
            Utf16Range::new(2, 2),
        ] {
            let s = h.stamp();
            for request in [
                TextInputRequest::replace_range(s, r, "bad", None),
                SetMarkedText {
                    expected_target: s.target,
                    expected_content: s.content,
                    expected_composition: s.composition,
                    replace_range_utf16: Some(r),
                    text: "bad".into(),
                    relative_selection_utf16: [0, 0],
                    clauses: vec![],
                },
            ] {
                assert_eq!(h.apply(request), Err(TextInputError::InvalidBoundary));
                assert_eq!(h.stamp(), s);
            }
        }
    }
}
#[test]
fn sequential_mixed_stream_edits_and_conflicts() {
    let mut h = Host::new(vec![para("tail"), code("文")]);
    let a = h.point(0, 0).block();
    let b = h.point(1, 0).block();
    h.mark("pre", None);
    for (i, chunk) in ["!", "?"].into_iter().enumerate() {
        let n = 3 + 3 * i;
        let c = ChangeSet::from_edits(n, [TextEdit::insert(n, "字")]).unwrap();
        h.v.queue_or_apply_stream_steps(vec![
            Step::text(a, 4 + i..4 + i, chunk),
            Step::ReplaceCodeText(b, c),
        ])
        .unwrap();
    }
    h.apply(CommitComposition {
        expected: h.stamp(),
        text: "OK".into(),
    })
    .unwrap();
    h.v.flush_pending_stream();
    assert_eq!(h.public().text(), "OKtail!?\n文字字");
    assert_eq!(h.v.take_stream_error(), None);
    h.mark("x", Some(Utf16Range::new(0, 2)));
    h.v.queue_or_apply_stream_steps(vec![Step::text(a, 4..5, "长"), Step::text(a, 7..8, "?")])
        .unwrap();
    h.apply(UnmarkText {
        expected: h.stamp(),
    })
    .unwrap();
    h.v.flush_pending_stream();
    assert_eq!(h.public().text(), "xta长?!?\n文字字");
    h.mark("q", Some(Utf16Range::new(0, 2)));
    h.v.queue_or_apply_stream_steps(vec![Step::text(a, 1..2, "bad")])
        .unwrap();
    h.apply(UnmarkText {
        expected: h.stamp(),
    })
    .unwrap();
    assert_eq!(h.v.take_stream_error(), Some(DocError::StalePatch));
    assert_eq!(h.v.take_pending_stream().len(), 1);
    assert_eq!(h.public().text(), "qa长?!?\n文字字");
}
#[test]
fn display_selection_follows_directed_splice_and_atomic_gaps() {
    for blocks in [
        vec![para("abc"), para("def")],
        vec![code("abc"), code("def")],
    ] {
        let mut h = Host::new(blocks);
        h.sync();
        let s = h.stamp();
        h.apply(SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: Some(Utf16Range::new(1, 5)),
            text: "XYZ".into(),
            relative_selection_utf16: [3, 1],
            clauses: vec![],
        })
        .unwrap();
        h.sync();
        assert_eq!(h.public().selection_utf16(), [4, 2]);
        let sel = h.v.a11y_selection().unwrap();
        assert_eq!((sel.anchor.1, sel.focus.1), (4, 2));
        assert!(!h.v.query().selection_rects().is_empty());
        assert_eq!(
            h.v.query().caret_rect(),
            Some(h.v.bounds_for_range(Utf16Range::new(2, 2)).unwrap().rect())
        );
    }
    for gap in [0, 1] {
        let mut h = Host::new(vec![Block::new(BlockKind::Divider, "")]);
        let p = h.point(0, gap);
        h.v.set_selection(p, p).unwrap();
        h.mark("abc", None);
        h.sync();
        assert_eq!(h.runs()[0].0, "abc");
        let caret = h.v.query().caret_rect().unwrap();
        assert_eq!(caret.y >= 24., gap == 1);
        assert_eq!(h.v.a11y_selection().unwrap().focus.1, 3);
        assert_eq!(
            h.v.bounds_for_range(Utf16Range::new(gap + 3, gap + 3))
                .unwrap()
                .rect(),
            caret
        );
        h.apply(UnmarkText {
            expected: h.stamp(),
        })
        .unwrap();
        assert_eq!(h.v.state().editable_at(gap as u64).unwrap().text(), "abc");
    }
}
#[test]
fn explicit_undo_and_redo_are_directed() {
    for block in [para("abcde"), code("abcde")] {
        let mut h = Host::new(vec![block]);
        h.sync();
        h.v.set_selection(h.point(0, 4), h.point(0, 1)).unwrap();
        h.apply(TextInputRequest::replace_range(
            h.stamp(),
            Utf16Range::new(2, 3),
            "XYZ",
            Some([5, 2]),
        ))
        .unwrap();
        h.v.undo().unwrap();
        assert_eq!(h.public().selection_utf16(), [4, 1]);
        h.v.redo().unwrap();
        assert_eq!(h.public().selection_utf16(), [5, 2]);
    }
}

#[test]
fn unmark_commits_a_grapheme_larger_than_the_projection() {
    let mut h = Host::new(vec![para("")]);
    let text = format!("e{}", "\u{301}".repeat(3000));
    h.mark(&text, None);
    assert_eq!(h.public().marked_text(), Some(""));
    h.apply(UnmarkText {
        expected: h.stamp(),
    })
    .unwrap();
    assert_eq!(h.v.state().editable_at(0).unwrap().text(), text);
}

#[test]
fn directed_mark_in_mounted_code_uses_display_stops() {
    let mut h = Host::new(vec![code("abcde")]);
    h.sync();
    let s = h.stamp();
    h.apply(SetMarkedText {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        replace_range_utf16: Some(Utf16Range::new(1, 3)),
        text: "XYZ".into(),
        relative_selection_utf16: [3, 1],
        clauses: vec![],
    })
    .unwrap();
    h.sync();
    assert_eq!(h.public().selection_utf16(), [4, 2]);
    let sel = h.v.a11y_selection().unwrap();
    let runs = h.runs();
    let offset = |(token, index)| {
        let mut units = 0;
        for (text, key) in &runs {
            if *key == token {
                return units + index;
            }
            units += text.encode_utf16().count();
        }
        panic!("selection references an unpublished run")
    };
    assert_eq!([offset(sel.anchor), offset(sel.focus)], [4, 2]);
    let slot = h.v.mounted(h.point(0, 0).block()).unwrap();
    assert_eq!(
        h.v.query().caret_rect().unwrap(),
        slot.bounds_for_range(Utf16Range::new(2, 2)).unwrap().rect()
    );
    assert_eq!(
        h.v.query().selection_rects(),
        &[slot
            .union_bounds_for_range(Utf16Range::new(2, 4))
            .unwrap()
            .rect()]
    );
    assert_eq!(
        h.v.query().caret_rect().unwrap(),
        h.v.bounds_for_range(Utf16Range::new(2, 2)).unwrap().rect()
    );
    assert!(!h.v.query().selection_rects().is_empty());
    h.apply(UnmarkText {
        expected: h.stamp(),
    })
    .unwrap();
    assert_eq!(h.public().text(), "aXYZde");
}

#[test]
fn cross_atomic_mark_occupies_the_actual_insertion_gap() {
    for gap in [0, 1] {
        let mut h = Host::new(vec![Block::new(BlockKind::Divider, ""), para("ab")]);
        h.v.set_selection(h.point(1, 1), h.point(0, gap)).unwrap();
        h.mark("xyz", None);
        h.sync();
        let caret = h.v.query().caret_rect().unwrap();
        assert_eq!(caret.y >= 24., gap == 1);
        assert_eq!(h.v.a11y_selection().unwrap().focus.1, 3);
        h.apply(UnmarkText {
            expected: h.stamp(),
        })
        .unwrap();
        assert_eq!(h.v.state().editable_at(gap as u64).unwrap().text(), "xyz");
    }
}

#[test]
fn queued_tail_survives_a_join_and_a_shared_insertion_gap() {
    for start in [false, true] {
        let mut h = Host::new(vec![para("ab"), para("tail")]);
        let p = h.point(1, 4);
        if start {
            h.v.set_selection(p, p).unwrap();
        } else {
            h.v.set_selection(h.point(0, 1), h.point(1, 1)).unwrap();
        }
        h.mark("X", None);
        h.v.queue_or_apply_stream_steps(vec![
            Step::text(p.block(), 4..4, "!"),
            Step::text(p.block(), 5..5, "?"),
        ])
        .unwrap();
        h.apply(UnmarkText {
            expected: h.stamp(),
        })
        .unwrap();
        h.v.flush_pending_stream();
        assert_eq!(h.v.take_stream_error(), None);
        assert_eq!(
            h.public().text(),
            if start { "ab\ntailX!?" } else { "aXail!?" }
        );
    }
}

#[test]
fn external_edits_snap_and_preserve_history_association() {
    for (source, suffix) in [("e", "\u{301}"), ("\r", "\n")] {
        let mut h = Host::new(vec![para(source)]);
        let end = h.point(0, 1);
        h.v.set_selection(end, end).unwrap();
        h.mark("x", None);
        h.v.queue_or_apply_stream_steps(vec![Step::text(end.block(), 1..1, suffix)])
            .unwrap();
        h.apply(CancelComposition {
            expected: h.stamp(),
        })
        .unwrap();
        h.sync();
        assert_eq!(h.public().text(), source);
        h.v.flush_pending_stream();
        assert_eq!(h.v.take_stream_error(), None);
        assert_eq!(h.public().text(), format!("{source}{suffix}"));
        assert_eq!(h.public().selection_utf16(), [0; 2]);
    }
    let mut h = Host::new(vec![para("ab")]);
    let end = h.point(0, 2);
    h.v.set_selection(end, end).unwrap();
    h.mark("X", None);
    h.v.queue_or_apply_stream_steps(vec![Step::text(end.block(), 2..2, "!")])
        .unwrap();
    h.apply(UnmarkText {
        expected: h.stamp(),
    })
    .unwrap();
    h.v.flush_pending_stream();
    assert_eq!(h.public().text(), "abX!");
    assert_eq!(h.public().selection_utf16(), [3; 2]);
    assert!(h.v.undo().unwrap());
    assert_eq!(h.public().text(), "ab!");
    assert_eq!(h.public().selection_utf16(), [2; 2]);
    assert!(h.v.redo().unwrap());
    assert_eq!(h.public().selection_utf16(), [3; 2]);
}

#[test]
fn queued_sibling_gaps_follow_merges_reorders_and_failed_batches() {
    let mut h = Host::new(vec![para("ab"), para("cd")]);
    h.v.set_selection(h.point(0, 1), h.point(1, 1)).unwrap();
    h.mark("X", None);
    h.v.queue_or_apply_stream_steps(vec![
        Step::insert(ParentId::Root, 2, para("first")),
        Step::insert(ParentId::Root, 3, para("second")),
    ])
    .unwrap();
    h.apply(UnmarkText {
        expected: h.stamp(),
    })
    .unwrap();
    h.v.flush_pending_stream();
    assert_eq!(h.public().text(), "aXd\nfirst\nsecond");
    h.mark("X", None);
    h.v.queue_or_apply_stream_steps(vec![Step::insert(ParentId::Root, 1, para("before first"))])
        .unwrap();
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    h.v.apply(Step::MoveSubtree(h.point(2, 0).block(), ParentId::Root, 0))
        .unwrap();
    h.v.flush_pending_stream();
    assert_eq!(h.public().text(), "second\naXd\nbefore first\nfirst");
    h.mark("X", None);
    h.v.queue_or_apply_stream_steps(vec![
        Step::text(h.point(0, 0).block(), 0..0, "prefix"),
        Step::insert(ParentId::Root, 999, para("invalid")),
    ])
    .unwrap();
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    let rev = h.stamp().content.doc_rev;
    h.v.flush_pending_stream();
    assert!(h.v.take_stream_error().is_some());
    assert_eq!(h.stamp().content.doc_rev, rev);
    assert_eq!(h.v.take_pending_stream().len(), 2);
}

#[test]
fn surrounding_deletion_validates_only_the_final_seam() {
    for (source, valid) in [("\nX\r\u{301}", true), ("eX\r\u{301}", false)] {
        let mut h = Host::new(vec![para(source)]);
        let point = h.point(0, 2);
        h.v.set_selection(point, point).unwrap();
        let stamp = h.stamp();
        let result = delete_sides(&mut h, 1, 1);
        if valid {
            result.unwrap();
            assert_eq!(h.public().text(), "\n\u{301}");
            assert_eq!(h.public().selection_utf16(), [1; 2]);
            assert!(h.v.undo().unwrap());
        } else {
            assert_eq!(result, Err(TextInputError::InvalidBoundary));
            assert_eq!(h.stamp(), stamp);
            assert!(!h.v.undo().unwrap());
        }
        assert_eq!(h.public().text(), source);
        assert_eq!(h.v.selection(), Some([point; 2]));
    }
}

#[test]
fn explicit_requests_round_trip_normalized_display_stops() {
    for (source, range, mark, cursor, expected, after) in [
        ("a\nb", 1..1, "\r", 1, 3, "a\n!b"),
        ("a\rb", 2..2, "\n", 0, 1, "a!\rb"),
        ("a\rX\nb", 2..3, "", 0, 3, "a\rX\n!b"),
        ("e\r\u{301}", 1..2, "", 0, 0, "!e\r\u{301}"),
        ("ex", 1..1, "\u{301}", 0, 0, "!ex"),
    ] {
        for block in [para(source), code(source)] {
            let mut h = Host::new(vec![block]);
            let s = h.stamp();
            h.apply(SetMarkedText {
                expected_target: s.target,
                expected_content: s.content,
                expected_composition: s.composition,
                replace_range_utf16: Some(Utf16Range::new(range.start, range.end)),
                text: mark.into(),
                relative_selection_utf16: [cursor; 2],
                clauses: vec![],
            })
            .unwrap();
            h.sync();
            assert_eq!(h.public().selection_utf16(), [expected; 2]);
            assert!(h.v.query().caret_rect().is_some(), "{source:?}");
            h.apply(TextInputRequest::replace_range(
                h.stamp(),
                Utf16Range::new(expected, expected),
                "!",
                None,
            ))
            .unwrap();
            assert_eq!(h.public().text(), after);
        }
    }
}

#[test]
fn merged_gaps_preserve_original_order_and_queue_rank() {
    for (positions, expected) in [
        ([2, 1, 0], "Z\nAXB\nY\nW"),
        ([1, 3, 0], "Z\nAXB\nW\nY"),
        ([2, 1, 2], "AXB\nY\nZ\nW"),
        ([2, 2, 2], "AXB\nZ\nY\nW"),
        ([0, 3, 2], "W\nAXB\nZ\nY"),
        ([1, 2, 4], "AXB\nW\nY\nZ"),
    ] {
        let mut h = Host::new(vec![para("A"), para("B")]);
        h.v.set_selection(h.point(0, 1), h.point(1, 0)).unwrap();
        h.mark("X", None);
        for (at, label) in positions.into_iter().zip(["W", "Y", "Z"]) {
            h.v.queue_or_apply_stream_steps(vec![Step::insert(ParentId::Root, at, para(label))])
                .unwrap();
        }
        h.apply(UnmarkText {
            expected: h.stamp(),
        })
        .unwrap();
        h.v.flush_pending_stream();
        assert_eq!(h.v.take_stream_error(), None);
        assert_eq!(h.public().text(), expected, "{positions:?}");
    }
}

#[test]
fn synthetic_crlf_round_trips_across_leaf_kinds() {
    for first in [para("a"), code("a")] {
        for second in [para("b"), code("b")] {
            let mut h = Host::new(vec![first.clone(), second]);
            let p = h.point(0, 1);
            h.v.set_selection(p, p).unwrap();
            h.mark("\r", None);
            h.v.prepare_frame(Rect::new(0., 0., 360., 240.), &mut h.cache);
            let public = h.public();
            assert_eq!(public.text(), "a\r\nb");
            assert_eq!(public.marked().unwrap().range(), Utf16Range::new(1, 3));
            assert_eq!(public.selection_utf16(), [3; 2]);
            let range = Utf16Range::new(3, 3);
            let caret = h.v.query().caret_rect().unwrap();
            assert_eq!(caret, h.v.bounds_for_range(range).unwrap().rect());
            let token = h.v.a11y_selection().unwrap().focus;
            assert_eq!(token.1, 0);
            assert!(h.runs().contains(&("b".into(), token.0)));
            h.apply(TextInputRequest::replace_range(h.stamp(), range, "!", None))
                .unwrap();
            assert_eq!(h.public().text(), "a\n!b");
        }
    }
}

#[test]
fn replaced_atomic_controls_are_absent_until_cancel() {
    for kind in [
        BlockKind::Divider,
        BlockKind::CustomHostBlock {
            kind: "chart".into(),
            payload: vec![],
        },
    ] {
        for full in [false, true] {
            let mut h = Host::new(vec![para("a"), Block::new(kind.clone(), ""), para("b")]);
            let object = h.point(1, 0).block();
            let bounds = Rect::new(0., 0., 360., 240.);
            h.v.prepare_frame(bounds, &mut h.cache);
            let ticket = if matches!(kind, BlockKind::CustomHostBlock { .. }) {
                let ticket = h.v.request_height(object).unwrap();
                assert!(h.v.accept_height(ticket.with_height(76.)));
                h.v.prepare_frame(bounds, &mut h.cache);
                assert_eq!(h.v.query().block_rect(object).unwrap().height, 76.);
                Some(h.v.request_height(object).unwrap())
            } else {
                None
            };
            let [a, b] = if full {
                [h.point(1, 0), h.point(1, 1)]
            } else {
                [h.point(0, 1), h.point(2, 0)]
            };
            h.v.set_selection(b, a).unwrap();
            h.mark("X", None);
            if let Some(t) = ticket {
                assert!(!h.v.accept_height(t.with_height(99.)));
                assert!(h.v.request_height(object).is_none());
            }
            h.v.prepare_frame(bounds, &mut h.cache);
            assert!(!h.public().text().contains(OBJECT));
            assert!(h.runs().iter().all(|(s, _)| !s.contains(OBJECT)));
            assert!(h.v.request_height(object).is_none());
            if full {
                assert!(h.runs().iter().any(|(s, _)| s == "X"));
            } else {
                assert!(h.v.query().block_rect(object).is_none());
                assert_ne!(h.v.hit_test([16., 36.]).unwrap().block(), object);
            }
            h.apply(CancelComposition {
                expected: h.stamp(),
            })
            .unwrap();
            h.v.prepare_frame(bounds, &mut h.cache);
            assert!(h.runs().iter().any(|(s, _)| s.contains(OBJECT)));
            assert!(h.v.query().block_rect(object).is_some());
            assert_eq!(h.v.selection(), Some([b, a]));
            if let Some(t) = ticket {
                let next = h.v.request_height(object).unwrap();
                assert_ne!(t.mount_lease_id(), next.mount_lease_id());
                assert!(!h.v.accept_height(t.with_height(99.)));
                assert!(h.v.accept_height(next.with_height(77.)));
            }
        }
    }
}

#[test]
fn queued_text_tracks_structural_cuts_in_both_directions() {
    for join in [false, true] {
        for travel in 0..=2 {
            let mut h = Host::new(if join {
                vec![para("ab"), para("cd")]
            } else {
                vec![para("abcd")]
            });
            let a = h.point(0, 0).block();
            let p = if join { h.point(1, 2) } else { h.point(0, 4) };
            h.mark("x", None);
            h.v.queue_or_apply_stream_steps(vec![
                Step::text(a, 0..0, "+"),
                Step::text(p.block(), if join { 2..2 } else { 5..5 }, "!"),
            ])
            .unwrap();
            h.apply(CancelComposition {
                expected: h.stamp(),
            })
            .unwrap();
            h.v.apply(if join {
                Step::JoinBlock(a, p.block())
            } else {
                Step::SplitBlock(a, 2, 0)
            })
            .unwrap();
            if travel >= 1 {
                assert!(h.v.undo().unwrap());
            }
            if travel == 2 {
                assert!(h.v.redo().unwrap());
            }
            h.v.finish_input_batch();
            assert_eq!(h.v.take_stream_error(), None);
            assert_eq!(
                h.public().text(),
                if join == (travel == 1) {
                    "+ab\ncd!"
                } else {
                    "+abcd!"
                }
            );
        }
    }
    let mut h = Host::new(vec![para("abcd")]);
    let a = h.point(0, 0).block();
    h.mark("x", None);
    h.v.queue_or_apply_stream_steps(vec![Step::text(a, 1..3, "x"), Step::text(a, 3..3, "!")])
        .unwrap();
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    h.v.apply(Step::SplitBlock(a, 2, 0)).unwrap();
    assert_eq!(h.v.take_stream_error(), Some(DocError::StalePatch));
    assert_eq!(h.v.take_pending_stream().len(), 2);
    assert_eq!(h.public().text(), "ab\ncd");
}

#[test]
fn queued_adjacent_code_edits_keep_hidden_utf8_checks() {
    for (text, valid) in [("你", false), ("aé", true)] {
        let mut h = Host::new(vec![para("a"), code(text)]);
        let id = h.point(1, 0).block();
        h.mark("X", None);
        let edits = ChangeSet::from_edits(
            3,
            [TextEdit::replace(0, 1, ""), TextEdit::replace(1, 3, "")],
        )
        .unwrap();
        h.v.queue_or_apply_stream_steps(vec![Step::ReplaceCodeText(id, edits)])
            .unwrap();
        h.apply(UnmarkText {
            expected: h.stamp(),
        })
        .unwrap();
        assert_eq!(
            h.v.take_stream_error(),
            (!valid).then_some(DocError::InvalidBoundary)
        );
        assert_eq!(h.v.take_pending_stream().len(), usize::from(!valid));
        assert_eq!(h.public().text(), if valid { "Xa\n" } else { "Xa\n你" });
    }
}
#[test]
fn new_stream_drains_prior_cancelled_batch_first() {
    let mut h = Host::new(vec![para("a")]);
    let id = h.point(0, 0).block();
    h.mark("X", None);
    h.v.queue_or_apply_stream_steps(vec![Step::text(id, 1..1, "b")])
        .unwrap();
    h.apply(CancelComposition {
        expected: h.stamp(),
    })
    .unwrap();
    h.v.queue_or_apply_stream_steps(vec![Step::text(id, 2..2, "c")])
        .unwrap();
    assert_eq!(h.public().text(), "abc");
}
#[test]
fn synthetic_breaks_have_exact_native_coverage() {
    for (text, start, end) in [("a", 0, 2), ("a", 1, 2), ("a", 1, 3), ("a\r", 1, 3)] {
        let mut h = Host::new(vec![para(text), para("b")]);
        h.sync();
        let range = Utf16Range::new(start, end);
        let result = h.v.union_bounds_for_range(range).unwrap();
        assert_eq!(result.actual(), range);
        assert_eq!(result.precision(), TextGeometryPrecision::Exact);
        assert!(result.rect().height > 0.);
    }
}

#[test]
fn ending_offscreen_table_preedit_restores_extent_and_anchor_immediately() {
    for end in 0..3 {
        let mut blocks = vec![Block::table(vec![vec![
            "long original text in the first cell",
            "right",
        ]])];
        blocks.extend(vec![para("anchor"); 100]);
        let mut h = Host::new(blocks);
        let cell = h.point(1, 0);
        h.v.set_selection(cell, cell).unwrap();
        h.sync();
        h.v.jump_to_row(60);
        h.sync();
        let original = h.v.scroll_y();
        let anchor = h.v.reading_anchor();
        h.v.jump_to_row(0);
        h.sync();
        h.mark(&"preedit ".repeat(100), None);
        h.sync();
        h.v.jump_to_row(60);
        h.sync();
        assert!(h.v.scroll_y() > original + 200.);
        assert!(h.v.query().table_cell_rect(cell.block()).is_none());
        let expected = h.stamp();
        match end {
            0 => {
                h.apply(CancelComposition { expected }).unwrap();
            }
            1 => {
                h.apply(ClearMarkedText { expected }).unwrap();
            }
            _ => h.v.set_focused(false),
        }
        assert_eq!(h.v.reading_anchor(), anchor);
        assert_eq!(h.v.scroll_y(), original);
    }
}

#[test]
fn non_cancel_composition_exits_flush_pending_stream() {
    for exit in 0..5 {
        let mut h = Host::new(vec![para("abc"), para("tail")]);
        let a = h.point(0, 0).block();
        let b = h.point(1, 0).block();
        h.v.apply(Step::text(a, 0..0, "z")).unwrap();
        h.v.set_selection(h.point(0, 1), h.point(0, 1)).unwrap();
        h.sync();
        h.mark("X", None);
        h.v.queue_or_apply_stream_steps(vec![Step::text(b, 4..4, "!")])
            .unwrap();
        match exit {
            0 => {
                let s = h.stamp();
                h.apply(SetSelection {
                    expected_target: s.target,
                    expected_content: s.content,
                    selection_utf16: [2, 2],
                })
                .unwrap();
            }
            1 => {
                let rect = h.v.query().block_rect(a).unwrap();
                h.v.click([rect.x + 2., rect.y + 4.], false).unwrap();
            }
            2 => {
                h.v.key(fret_rich_editor::RichKey::Right, false, &mut h.cache)
                    .unwrap();
            }
            3 => {
                assert!(h.v.undo().unwrap());
            }
            _ => {
                h.v.set_protected(true);
                h.v.set_protected(false);
            }
        }
        assert!(!h.v.is_composing());
        assert_eq!(
            h.v.state().block_by_id(b).unwrap().text().as_str(),
            "tail!",
            "exit path {exit} must flush queued stream steps"
        );
    }
}

#[test]
fn bounds_for_range_covers_synthetic_breaks_and_cross_leaf_crlf() {
    // Non-union bounds_for_range on "a\nb": standalone '\n' (1..2) and paragraph-end range (1..3).
    {
        let mut h = Host::new(vec![para("a"), para("b")]);
        h.sync();
        let br = h.v.bounds_for_range(Utf16Range::new(1, 2)).unwrap();
        assert_eq!(br.actual(), Utf16Range::new(1, 2));
        assert_eq!(br.precision(), TextGeometryPrecision::Exact);
        assert!(br.rect().height > 0.);

        let cross = h.v.bounds_for_range(Utf16Range::new(1, 3)).unwrap();
        assert_eq!(cross.actual(), Utf16Range::new(1, 2));
        assert_eq!(cross.precision(), TextGeometryPrecision::Exact);
    }
    // Empty first paragraph "\nb": bounds_for_range(0..2) returns 0..1 break without PendingLayout.
    {
        let mut h = Host::new(vec![para(""), para("b")]);
        h.sync();
        let br = h.v.bounds_for_range(Utf16Range::new(0, 2)).unwrap();
        assert_eq!(br.actual(), Utf16Range::new(0, 1));
        assert_eq!(br.precision(), TextGeometryPrecision::Exact);
    }
    // Cross-leaf CRLF "a\r\nb": bounds_for_range(1..3) keeps CRLF atomic (1..3) and never splits.
    {
        let mut h = Host::new(vec![para("a\r"), para("b")]);
        h.sync();
        let crlf = h.v.bounds_for_range(Utf16Range::new(1, 3)).unwrap();
        assert_eq!(crlf.actual(), Utf16Range::new(1, 3));
        assert_eq!(crlf.precision(), TextGeometryPrecision::Exact);
    }
    // Multi-paragraph normal range "abc\ndef": bounds_for_range(1..6) still stops at line end 1..3.
    {
        let mut h = Host::new(vec![para("abc"), para("def")]);
        h.sync();
        let first_line = h.v.bounds_for_range(Utf16Range::new(1, 6)).unwrap();
        assert_eq!(first_line.actual(), Utf16Range::new(1, 3));
        assert_eq!(first_line.precision(), TextGeometryPrecision::Exact);
    }
}

fn portable_offer(rich: &RichClipboardOffer) -> fret_host::ClipboardOffer {
    let mut offer = fret_host::ClipboardOffer::new();
    if !rich.plain_text().is_empty() {
        offer = offer.with_text(rich.plain_text());
    }
    offer
}
#[test]
fn divider_survives_native_offer_without_plain_text() {
    let divider = Block::new(BlockKind::Divider, "");
    let mut h = Host::new(vec![divider.clone(), para("after")]);
    h.v.set_selection(h.point(0, 0), h.point(0, 1)).unwrap();
    let rich = h.v.copy_selection().unwrap().unwrap();
    let offer = portable_offer(&rich)
        .with_html(rich.html().unwrap())
        .with_binary(FRET_RICH_DOC_MIME, rich.rich_json().unwrap())
        .unwrap();
    assert_eq!(offer.text(), None);
    let (mime, bytes) = offer.binary().unwrap();
    assert_eq!(mime, FRET_RICH_DOC_MIME);
    let item = RichClipboardOffer::default()
        .with_html(offer.html().unwrap())
        .with_rich_json(bytes.to_vec());
    let p = h.point(0, 1);
    h.v.set_selection(p, p).unwrap();
    assert_eq!(
        h.v.paste_clipboard(&item, Default::default()),
        Ok(ClipboardPasteSource::RichJson)
    );
    assert_eq!(
        h.v.state().export_blocks(),
        [divider.clone(), divider, para("after")]
    );
}
#[test]
fn clipboard_offer_negotiates_fidelity_without_system_clipboard_io() {
    use ClipboardPasteSource::*;
    let mut block = para("note");
    block.content =
        InlineContent::from_parts("note", vec![], vec![MarkSpan::new(0..4, MarkKind::Bold)])
            .unwrap();
    let mut h = Host::new(vec![block.clone()]);
    h.v.set_selection(h.point(0, 0), h.point(0, 4)).unwrap();
    let rich = h.v.copy_selection().unwrap().unwrap();
    let plain = portable_offer(&rich);
    let html = plain.clone().with_html(rich.html().unwrap());
    let native = html
        .clone()
        .with_binary(FRET_RICH_DOC_MIME, rich.rich_json().unwrap())
        .unwrap();
    let corrupt = html
        .clone()
        .with_binary(FRET_RICH_DOC_MIME, b"corrupt")
        .unwrap();
    for (offer, expected) in [
        (native, RichJson),
        (corrupt, Html),
        (html, Html),
        (plain, PlainText),
    ] {
        let mut item = RichClipboardOffer::new(offer.text().unwrap_or_default());
        if let Some(markup) = offer.html() {
            item = item.with_html(markup)
        }
        if let Some((FRET_RICH_DOC_MIME, data)) = offer.binary() {
            item = item.with_rich_json(data.to_vec());
        }
        let mut target = Host::new(vec![para("")]);
        assert_eq!(
            target.v.paste_clipboard(&item, Default::default()).unwrap(),
            expected
        );
        assert_eq!(
            target.v.state().export_blocks(),
            [if expected == PlainText {
                para("note")
            } else {
                block.clone()
            }]
        );
        assert!(target.v.undo().unwrap());
        assert_eq!(target.public().text(), "");
    }
}

#[test]
fn companion_window_mounts_alongside_native_text_and_routes_actions() {
    use BlockKind::*;
    use accesskit::{Role, Toggled, TreeId};
    use fret_core::semantics::{SemanticsActions as A, SemanticsRole as R};
    let mut link = para("Read guide");
    link.content = InlineContent::from_parts(
        "Read guide",
        vec![],
        vec![MarkSpan::new(
            5..10,
            MarkKind::Link("https://example.org".into()),
        )],
    )
    .unwrap();
    let mut blocks = vec![
        Block::new(Heading { level: 2 }, "Release"),
        Block::new(TaskListItem { checked: true }, "Ready"),
        Block::new(Toggle { collapsed: false }, "Details"),
        Block::table(vec![
            vec!["Name", "State"],
            vec!["Core", "Ready"],
            vec!["UI", "Ready"],
        ]),
        Block::new(BulletListItem, "Install"),
        Block::new(Divider, ""),
        link,
        code("let i = 1;"),
        Block::new(Quote, "Good"),
        Block::new(
            Callout {
                tone: "warning".into(),
                icon: String::new(),
            },
            "Warning",
        ),
    ];
    blocks.resize(10000, Block::new(Heading { level: 3 }, "Far away"));
    let mut h = Host::new(blocks);
    let bounds = Rect::new(0., 0., 480., 620.);
    for id in [h.ui.root, h.bridge.node()] {
        h.ui.tree.node_mut(id).unwrap().set_bounds(bounds).unwrap();
    }
    let stats = h.v.prepare_frame(bounds, &mut h.cache);
    let mut items = vec![];
    h.v.companion_semantics(&mut items);
    assert!(stats.visited_rows < 32 && items.len() <= stats.visited_rows + 6);
    let find = |role| items.iter().find(|i| i.node.role == role).unwrap();
    assert_eq!(find(R::Link).node.label.as_deref(), Some("guide"));
    assert_eq!(
        find(R::Link).node.description.as_deref(),
        Some("https://example.org")
    );
    assert_eq!(
        find(R::Table)
            .node
            .properties
            .as_ref()
            .unwrap()
            .column_count,
        Some(2)
    );
    assert_eq!(find(R::ListItem).node.position_in_set, Some(5));
    assert!(find(R::Table).bounds.height > find(R::Row).bounds.height);
    assert_eq!(
        find(R::Alert)
            .node
            .properties
            .as_ref()
            .unwrap()
            .role_description
            .as_deref(),
        Some("callout")
    );
    let mut ids = std::collections::HashMap::new();
    for item in &items {
        assert_eq!(item.bounds.intersection(bounds), Some(item.bounds));
        let parent = item.parent.map_or(h.ui.root, |key| ids[&key]);
        let id =
            h.ui.tree
                .spawn_child(parent, NodeKind::Box, NodeStyle::default())
                .unwrap();
        let mut node = h.ui.tree.node_mut(id).unwrap();
        node.set_bounds(item.bounds).unwrap();
        node.set_semantics(Some(item.node.clone())).unwrap();
        assert!(ids.insert((item.block_id, item.sub_id), id).is_none());
    }
    let mut adapter = Accessibility::default();
    adapter.set_active(true);
    adapter.begin_custom_text_publish(&h.ui.tree, h.ui.root, TreeId::ROOT);
    h.bridge
        .publish(&h.ui.tree, &mut adapter, &h.v, (0., 0.))
        .unwrap();
    adapter.finish_custom_text_publish();
    let mut updates = adapter.update(
        &h.ui.tree,
        h.ui.root,
        &mut h.cache,
        GraftTarget {
            tree_id: TreeId::ROOT,
            scale: 1.,
        },
    );
    let tree = accesskit_consumer::Tree::new(updates.remove(0), true);
    let mounted = |id| {
        tree.state()
            .node_by_tree_local_id(adapter.published_id(id).unwrap(), TreeId::ROOT)
            .unwrap()
    };
    assert!(mounted(h.bridge.node()).children().len() > 0);
    let companion = |role| {
        let i = find(role);
        mounted(ids[&(i.block_id, i.sub_id)])
    };
    for (source, target) in [
        (R::Heading, Role::Heading),
        (R::CheckBox, Role::CheckBox),
        (R::Button, Role::Button),
        (R::Table, Role::Table),
        (R::Row, Role::Row),
        (R::ColumnHeader, Role::ColumnHeader),
        (R::Cell, Role::Cell),
        (R::ListItem, Role::ListItem),
        (R::Separator, Role::Splitter),
        (R::Link, Role::Link),
    ] {
        assert_eq!(companion(source).role(), target);
    }
    assert_eq!(companion(R::Table).data().row_count(), Some(3));
    assert_eq!(companion(R::Table).data().column_count(), Some(2));
    assert_eq!(companion(R::Row).data().size_of_set(), Some(3));
    assert!(!find(R::Link).node.actions.contains(A::ACTIVATE));
    assert_eq!(companion(R::Heading).level(), Some(2));
    assert_eq!(companion(R::CheckBox).toggled(), Some(Toggled::True));
    assert_eq!(companion(R::Button).data().is_expanded(), Some(true));
    let task = find(R::CheckBox).block_id;
    let toggle = find(R::Button).block_id;
    for (id, action, kind) in [
        (task, A::ACTIVATE, TaskListItem { checked: false }),
        (toggle, A::COLLAPSE, Toggle { collapsed: true }),
        (toggle, A::ACTIVATE, Toggle { collapsed: true }),
    ] {
        let before = h.v.state().block_by_id(id).unwrap().kind().clone();
        assert!(h.v.apply_companion_semantic_action(id, action).unwrap());
        assert_eq!(h.v.state().block_by_id(id).unwrap().kind(), &kind);
        assert!(h.v.undo().unwrap());
        assert_eq!(h.v.state().block_by_id(id).unwrap().kind(), &before);
    }
    h.v.companion_semantics(&mut items);
    assert!(items.is_empty());
    h.v.jump_to_row(9000);
    h.v.prepare_frame(bounds, &mut h.cache);
    h.v.companion_semantics(&mut items);
    assert!(!items.is_empty() && items.len() < 24);
    assert!(items.iter().all(|i| i.node.level == Some(3)));
    h.v.set_protected(true);
    h.v.prepare_frame(bounds, &mut h.cache);
    h.v.companion_semantics(&mut items);
    assert!(items.is_empty());
    assert!(
        !h.v.apply_companion_semantic_action(task, A::ACTIVATE)
            .unwrap()
    );
}

#[test]
fn companion_menu_routes_to_editor_and_hidden_descendants_decline() {
    use fret_core::semantics::{SemanticsActions as A, SemanticsRole as R};
    let mut h = Host::new(vec![
        para(""),
        Block::new(BlockKind::Toggle { collapsed: true }, "more").with_children(vec![Block::new(
            BlockKind::TaskListItem { checked: false },
            "task",
        )]),
    ]);
    let task = h.v.state().block_at_rank(2).unwrap();
    assert!(
        !h.v.apply_companion_semantic_action(task, A::ACTIVATE)
            .unwrap()
    );
    h.v.type_text("/head").unwrap();
    h.v.prepare_frame(Rect::new(0., 0., 360., 260.), &mut h.cache);
    let mut items = vec![];
    h.v.companion_semantics(&mut items);
    let item = items
        .iter()
        .filter(|i| i.node.role == R::MenuItem)
        .nth(2)
        .unwrap();
    assert!(
        h.v.apply_companion_sub_action(item.block_id, item.sub_id, A::ACTIVATE)
            .unwrap()
    );
    assert_eq!(
        h.v.state().block_by_id(item.block_id).unwrap().kind(),
        &BlockKind::Heading { level: 3 }
    );
}

#[test]
fn companion_omits_link_group_until_the_link_scrolls_into_view() {
    use fret_core::semantics::SemanticsRole as R;
    let text = "paragraph\n".repeat(20) + "guide";
    let mut block = para("");
    block.content = InlineContent::from_parts(
        &text,
        vec![],
        vec![MarkSpan::new(
            text.len() - 5..text.len(),
            MarkKind::Link("https://example.org".into()),
        )],
    )
    .unwrap();
    let mut h = Host::new(vec![block]);
    let mut items = vec![];
    h.v.prepare_frame(VIEW, &mut h.cache);
    h.v.companion_semantics(&mut items);
    assert!(items.is_empty());
    h.v.set_scroll(h.v.scroll_limit());
    h.v.prepare_frame(VIEW, &mut h.cache);
    h.v.companion_semantics(&mut items);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].node.role, R::Group);
    assert_eq!(items[1].node.role, R::Link);
    assert_eq!(items[1].parent, Some((items[0].block_id, 0)));
}

#[test]
fn keyboard_commits_run_authoring_reactions_but_native_insertion_is_literal() {
    use fret_core::InputEvent;
    use fret_host::text_surface::TextGesture;
    let mut h = Host::new(vec![para(""), para(""), para("")]);
    h.v.add_reaction(MarkdownShortcutReaction);
    let type_keys = |h: &mut Host, index, keys: &[&str]| {
        let point = h.point(index, 0);
        h.v.set_selection(point, point).unwrap();
        for &key in keys {
            h.sync();
            let event = InputEvent::TextCommit(key.into());
            let ui = &mut h.ui;
            h.bridge.observe_pre_dispatch(&ui.tree, &event);
            let mut response = ui.controls.dispatch(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                event.clone(),
                Default::default(),
            );
            assert!(matches!(
                h.bridge.route(ui, &event, &mut response, &mut h.v),
                Some(TextGesture::InputApplied)
            ));
        }
    };
    type_keys(&mut h, 0, &["#", " "]);
    assert_eq!(
        h.v.state().editable_at(0).unwrap().kind(),
        &BlockKind::Heading { level: 1 }
    );
    type_keys(&mut h, 1, &["/", "head"]);
    assert_eq!(h.v.slash_menu().unwrap().query, "head");
    let p = h.point(2, 0);
    h.v.set_selection(p, p).unwrap();
    h.sync();
    h.apply(InsertText {
        expected: h.stamp(),
        text: "# ".into(),
    })
    .unwrap();
    assert_eq!(
        h.v.state().editable_at(2).unwrap().kind(),
        &BlockKind::Paragraph
    );
}

#[test]
fn typing_over_a_native_mark_requires_its_stamp_and_commits_literally() {
    let mut h = Host::new(vec![para("")]);
    h.v.add_reaction(MarkdownShortcutReaction);
    h.sync();
    let type_text = |expected| TypeText {
        expected,
        text: "# ".into(),
        time_ns: 1,
    };
    let previous = h.stamp().composition;
    h.mark("preedit", None);
    let mut stale = h.stamp();
    stale.composition = previous;
    assert_eq!(
        h.apply(type_text(stale)),
        Err(TextInputError::StaleComposition)
    );
    assert!(h.v.is_composing());
    h.apply(type_text(h.stamp())).unwrap();
    assert!(!h.v.is_composing());
    assert_eq!(h.v.state().export_blocks(), [para("# ")]);
}
