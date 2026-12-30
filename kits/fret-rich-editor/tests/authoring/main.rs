#![forbid(unsafe_code)]
use fret_core::text::{TextLayoutCache, target::*};
use fret_render::Rect;
use fret_rich_doc::{BlockKind::*, *};
use fret_rich_editor::*;
mod interactions;
mod interchange;
fn view(blocks: Vec<Block>) -> RichEditorView {
    RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            blocks,
        )
        .unwrap(),
        RichEditorConfig::default().with(|c| c.markdown_shortcuts = true),
        Default::default(),
    )
}
fn point(v: &RichEditorView, i: u64, p: usize) -> DocPoint {
    DocPoint::new(v.state().editable_at(i).unwrap().id(), p)
}
fn para(text: &str) -> Block {
    Block::new(Paragraph, text)
}
fn code(text: &str) -> Block {
    Block::new(
        CodeBlock {
            language: "rust".into(),
        },
        text,
    )
}
fn compose(v: &mut RichEditorView) {
    let stamp = v.input_status().stamp();
    v.apply_input(TextInputRequest::SetMarkedText {
        expected_target: stamp.target,
        expected_content: stamp.content,
        expected_composition: stamp.composition,
        replace_range_utf16: None,
        text: "字".into(),
        relative_selection_utf16: [1; 2],
        clauses: vec![],
    })
    .unwrap();
}
#[test]
fn markdown_shortcuts_keep_literal_history() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    for (prefix, kind) in (1..=6)
        .map(|level| ("#".repeat(level as usize), Heading { level }))
        .chain([
            ("-".into(), BulletListItem),
            ("*".into(), BulletListItem),
            ("3.".into(), OrderedListItem { start: 3 }),
            ("[ ]".into(), TaskListItem { checked: false }),
            ("[x]".into(), TaskListItem { checked: true }),
            ("[X]".into(), TaskListItem { checked: true }),
            (">".into(), Quote),
            (
                "```rust".into(),
                CodeBlock {
                    language: "rust".into(),
                },
            ),
            (
                "```".into(),
                CodeBlock {
                    language: String::new(),
                },
            ),
            ("---".into(), Divider),
        ])
    {
        let mut v = view(vec![para("")]);
        let id = point(&v, 0, 0).block();
        v.type_text(&prefix).unwrap();
        let enter = matches!(kind, CodeBlock { .. } | Divider);
        if enter {
            v.key(RichKey::Enter, false, &mut c).unwrap()
        } else {
            v.type_text(" ").unwrap()
        }
        let node = v.state().block_by_id(id).unwrap();
        assert_eq!(node.kind(), &kind);
        assert_eq!(node.text(), "");
        let p = point(&v, u64::from(kind == Divider), 0);
        assert_eq!(v.selection(), Some([p; 2]));
        if kind == Divider {
            assert_eq!(v.state().block_by_id(p.block()).unwrap().kind(), &Paragraph);
        }
        assert!(v.undo().unwrap());
        let literal = if enter { prefix } else { prefix + " " };
        assert_eq!(v.state().export_blocks(), [para(&literal)]);
        assert_eq!(v.selection(), Some([DocPoint::new(id, literal.len()); 2]));
        assert!(v.redo().unwrap());
        assert_eq!(v.selection(), Some([p; 2]));
    }
}
#[test]
fn invalid_and_structural_prefixes_remain_literal() {
    for s in ["#######", "0.", "4294967296.", "000000001.", "+3.", "foo #"] {
        let mut v = view(vec![para("")]);
        v.type_text(s).unwrap();
        v.type_text(" ").unwrap();
        assert_eq!(v.state().export_blocks(), [para(&format!("{s} "))]);
    }
    for (b, i) in [
        (code(""), 0),
        (Block::table(vec![vec![""]]), 0),
        (
            Block::new(BulletListItem, "a").with_children(vec![para("")]),
            1,
        ),
    ] {
        let mut v = view(vec![b]);
        let p = point(&v, i, 0);
        v.set_selection(p, p).unwrap();
        v.type_text("#").unwrap();
        v.type_text(" ").unwrap();
        assert_eq!(v.state().editable_at(i).unwrap().text(), "# ");
    }
}
struct Cycle;
impl RichReaction for Cycle {
    fn react(&self, c: &ReactionContext<'_>) -> Option<ReactionPlan> {
        let id = c.block_id();
        let k = c.state().block_by_id(id).unwrap().kind();
        Some(
            ReactionPlan::new(vec![Step::ConvertBlock(
                id,
                if *k == Paragraph { Quote } else { Paragraph },
            )])
            .with_selection([c.caret(); 2]),
        )
    }
}
#[test]
fn cycle_budget_and_ime_exclusion() {
    let mut v = view(vec![para("")]);
    v.add_reaction(Cycle);
    let rev = v.state().revision();
    v.type_text("a").unwrap();
    assert_eq!(v.state().revision() - rev, 5);
    compose(&mut v);
    let stamp = v.input_status().stamp();
    assert_eq!(v.type_text(" "), Err(DocError::StalePatch));
    v.key(RichKey::Enter, false, &mut TextLayoutCache::default())
        .unwrap();
    assert!(v.is_composing());
    assert_eq!(stamp, v.input_status().stamp());
    v.paste_clipboard(&RichClipboardOffer::new("# "), Default::default())
        .unwrap();
    assert!(!v.is_composing());
    assert_eq!(v.state().export_blocks(), [para("a# ")]);
    v.undo().unwrap();
    assert_eq!(v.state().export_blocks(), [para("a")]);
}
