#![forbid(unsafe_code)]
use fret_core::text::{BeforeInputKind, TextInputProjection, TextInputTarget};
use fret_editor::*;
mod sticky;
fn offer(v: &mut EditorView, template: &str) {
    v.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("demo", template)],
        "",
    ));
}
fn key(v: &mut EditorView, key: IdeKey) {
    assert!(v.handle_ide_key(key, 1, 2).unwrap());
}
fn selected(v: &EditorView, expected: &str) {
    for s in v.selection().iter() {
        assert_eq!(v.rope().slice(s.range()).unwrap().to_cow(), expected);
    }
}
#[test]
fn nested_defaults_choices_and_malformed_input() {
    let item = CompletionItem::snippet("", r"$1 ${1|a\,b,c\|d,\\|} ${1:ignored} \$ \} \\");
    assert_eq!(item.insert_text, r"a,b a,b a,b $ } \");
    for s in item.snippet_tabstops {
        assert_eq!(s.choices, ["a,b", "c|d", "\\"]);
    }
    for input in [
        "${1:abc ${2:def}",
        "${1|a,b}",
        "${1:$1}",
        &"${1:".repeat(1000),
    ] {
        assert_eq!(CompletionItem::snippet("", input).insert_text, input);
    }
    let mut v = EditorView::from_text("");
    offer(&mut v, "${1:fn ${2:name}(${3:x: ${4:i32}})}\r\n$1 $4$0");
    key(&mut v, IdeKey::Tab);
    key(&mut v, IdeKey::BackTab);
    selected(&v, "fn name(x: i32)");
    for t in ["name", "x: i32", "i32"] {
        key(&mut v, IdeKey::Tab);
        selected(&v, t);
    }
    v.insert_text("类型🚀", BeforeInputKind::InsertText, 1)
        .unwrap();
    for t in ["x: 类型🚀", "name", "fn name(x: 类型🚀)"] {
        key(&mut v, IdeKey::BackTab);
        selected(&v, t);
    }
    v.insert_text("done", BeforeInputKind::InsertText, 2)
        .unwrap();
    assert_eq!(v.rope(), "done\r\ndone 类型🚀");
    key(&mut v, IdeKey::Tab);
    selected(&v, "类型🚀");
    key(&mut v, IdeKey::Tab);
    assert!(!v.snippet_active());
}
#[test]
fn nested_multicursor_boundaries_and_parent_retirement() {
    let mut v = EditorView::from_text("|");
    v.set_selection(SelectionSet::from_ranges(
        [SelectionRange::caret(0), SelectionRange::caret(1)],
        1,
        v.rope(),
    ));
    offer(&mut v, "${1:a ${2:b}}$3$0");
    key(&mut v, IdeKey::Tab);
    key(&mut v, IdeKey::Tab);
    for s in ["foo", "!"] {
        v.insert_text(s, BeforeInputKind::InsertText, 2).unwrap();
    }
    key(&mut v, IdeKey::BackTab);
    selected(&v, "a foo!");
    assert_eq!(v.selection().len(), 2);
    v.insert_text("x", BeforeInputKind::InsertText, 3).unwrap();
    key(&mut v, IdeKey::Tab);
    assert_eq!(
        v.selection().ranges(),
        [SelectionRange::caret(1), SelectionRange::caret(3)]
    );
    key(&mut v, IdeKey::Tab);
    assert!(!v.snippet_active());
}
fn linked(v: &EditorView) -> bool {
    let TextInputProjection::Public(p) = v.input_projection() else {
        panic!()
    };
    p.has_linked_targets()
}
fn settle(v: &mut EditorView, mode: usize) {
    let Some(Ok(TransactionOutcome::Proposed(p))) = v.last_commit_result() else {
        panic!("{:?}", v.last_commit_result())
    };
    let decision = match mode {
        0 => HostSettlementDecision::Rejected,
        1 => HostSettlementDecision::Superseded,
        _ => HostSettlementDecision::Applied {
            revision: p.base_revision() + 1,
            canonical: if mode == 2 {
                p.changes().clone()
            } else {
                ChangeSet::from_edits(v.rope().len_bytes(), [TextEdit::insert(0, "#")]).unwrap()
            },
        },
    };
    v.settle_host_proposal(p.proposal_id(), decision).unwrap();
}
#[test]
fn only_exact_settlement_installs_or_moves_mirrors() {
    for kind in 0..3 {
        let mut store = EditorStore::new();
        let doc = store.open_document("", SettlementMode::HostSettled);
        let k = store.open_view(doc).unwrap();
        let mut v =
            EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), k).unwrap();
        offer(&mut v, "${1|alpha,beta,gamma|} $1 ${2:next}$0");
        for mode in 0..3 {
            v.commit_completion_with_outcome(1).unwrap();
            assert!(!v.snippet_active() && v.completion().is_some());
            assert_eq!(v.rope(), "");
            settle(&mut v, mode);
        }
        assert_eq!(
            v.active_snippet_choices().unwrap(),
            ["alpha", "beta", "gamma"]
        );
        for mode in 0..4 {
            let before = v.rope().clone();
            match kind {
                0 => {
                    v.select_snippet_choice_with_outcome(if mode == 3 { 2 } else { 1 }, 3)
                        .unwrap();
                }
                1 => {
                    v.insert_text("beta", BeforeInputKind::InsertText, 3)
                        .unwrap();
                }
                _ => {
                    v.ime_set_preedit(Some(ActivePreedit::new(
                        v.selection().primary().from(),
                        "拼",
                        3..3,
                    )))
                    .unwrap();
                    for k in [IdeKey::Tab, IdeKey::BackTab] {
                        assert!(!v.handle_ide_key(k, 1, 1).unwrap());
                    }
                    v.ime_commit("beta", 4).unwrap();
                }
            }
            assert_eq!(v.rope(), &before);
            settle(&mut v, mode);
            assert!(v.snippet_active());
            if mode < 2 {
                assert_eq!(v.rope(), &before);
            }
            if mode == 2 {
                assert_eq!(v.rope(), "beta beta next");
            }
            assert_eq!(linked(&v), mode != 3);
            if mode == 3 {
                assert!(v.active_snippet_choices().is_none());
                assert!(!v.select_snippet_choice(0, 5).unwrap());
                assert_eq!(v.rope(), "#beta beta next");
            }
        }
        key(&mut v, IdeKey::Tab);
        selected(&v, "next");
    }
}

#[test]
fn empty_nested_stops_and_adjacent_siblings_keep_their_own_edges() {
    let mut v = EditorView::from_text("");
    offer(&mut v, "${1:${2:}}${3|,other|}$0");
    key(&mut v, IdeKey::Tab);
    key(&mut v, IdeKey::Tab);
    v.insert_text("a", BeforeInputKind::InsertText, 1).unwrap();
    key(&mut v, IdeKey::Tab);
    assert!(v.select_snippet_choice(1, 2).unwrap());
    assert_eq!(v.rope(), "aother");
    key(&mut v, IdeKey::BackTab);
    selected(&v, "a");
    key(&mut v, IdeKey::BackTab);
    selected(&v, "a");
    v.insert_text("new", BeforeInputKind::InsertText, 3)
        .unwrap();
    key(&mut v, IdeKey::Tab);
    selected(&v, "other");
    key(&mut v, IdeKey::Tab);
    assert_eq!(v.selection().primary().head, 8);
    assert!(!v.snippet_active());
}

#[test]
fn partial_overwrite_retires_only_the_crossed_child() {
    let mut v = EditorView::from_text("");
    offer(&mut v, "${1:abc ${2:def} ${3:ghi}}$0");
    key(&mut v, IdeKey::Tab);
    v.set_selection(SelectionSet::single(SelectionRange::new(2, 5)));
    v.insert_text("🚀", BeforeInputKind::InsertText, 1).unwrap();
    key(&mut v, IdeKey::Tab);
    selected(&v, "ghi");
    key(&mut v, IdeKey::BackTab);
    selected(&v, "ab🚀ef ghi");
    key(&mut v, IdeKey::BackTab);
    selected(&v, "ab🚀ef ghi");
}
mod remediation;
