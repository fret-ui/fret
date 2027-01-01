use fret_core::{
    FocusMode, InputEvent, NodeId, NodeKind, NodeStyle, UiTree, Utf16Range,
    text::{TextEditConfig, TextLayoutCache},
};
use fret_render::Rect;

fn editor(value: &str) -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let id = tree.spawn(
        NodeKind::Text(value.into()),
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    );
    tree.set_text_input(id, Some(TextEditConfig::default()));
    assert!(tree.set_focus_in(id, id));
    (tree, id)
}

fn preedit(tree: &mut UiTree, id: NodeId, text: &str, selected: Option<Utf16Range>) -> bool {
    tree.dispatch(
        id,
        InputEvent::ImePreedit {
            text: text.into(),
            selection_utf16: selected,
        },
        Default::default(),
    )
    .consumed
}

#[test]
fn focused_empty_text_input_ime_query_is_unclipped_with_positive_height() {
    let (mut tree, id) = editor("");
    tree.node_mut(id)
        .unwrap()
        .set_bounds(Rect::new(12.0, 18.0, 160.0, 28.0))
        .unwrap();
    let mut cache = TextLayoutCache::new();
    let query = tree.ime_query(id, &mut cache).unwrap();
    assert!(!query.clipped());
    assert!(query.cursor_area().height > 0.0);

    // Even an auto-sized zero-width empty input keeps an unclipped caret height.
    tree.node_mut(id)
        .unwrap()
        .set_bounds(Rect::new(12.0, 18.0, 0.0, 28.0))
        .unwrap();
    let tight = tree.ime_query(id, &mut cache).unwrap();
    assert!(!tight.clipped());
    assert!(tight.cursor_area().height > 0.0);
}

#[test]
fn ime_anchor_at_tight_edge_matches_preedit() {
    let (mut tree, id) = editor("");
    tree.node_mut(id)
        .unwrap()
        .set_bounds(Rect::new(110.0, 18.0, 0.0, 28.0))
        .unwrap();
    let mut cache = TextLayoutCache::new();
    let caret = tree.ime_query(id, &mut cache).unwrap();
    assert!(preedit(&mut tree, id, "a", Some(Utf16Range::new(0, 0))));
    let marked = tree.ime_query(id, &mut cache).unwrap();
    assert!(!caret.clipped());
    assert_eq!(caret.clipped(), marked.clipped());
    assert_eq!(caret.cursor_area(), marked.cursor_area());
}

#[test]
fn ime_query_distinguishes_a_rotated_collapsed_mark_from_a_visible_caret() {
    let (mut tree, id) = editor("");
    tree.node_mut(id)
        .unwrap()
        .set_bounds(Rect::new(12.0, 18.0, 160.0, 28.0))
        .unwrap();
    tree.node_mut(id)
        .unwrap()
        .set_transform(fret_core::Transform2d {
            scale: [0.0, 1.0],
            rotation: std::f32::consts::FRAC_PI_4,
            ..Default::default()
        })
        .unwrap();
    assert!(preedit(&mut tree, id, "あ", None));
    let mut cache = TextLayoutCache::new();
    let marked = tree.ime_query(id, &mut cache).unwrap();
    assert_eq!(
        marked.marked_range_utf16(),
        Some(Utf16Range { start: 0, end: 1 })
    );
    assert!(marked.clipped());
    assert_eq!(
        [marked.cursor_area().width, marked.cursor_area().height],
        [0.0; 2]
    );

    assert!(tree.discard_text_preedit(id, id));
    let caret = tree.ime_query(id, &mut cache).unwrap();
    assert!(caret.marked_range_utf16().is_none());
    assert!(!caret.clipped());
    assert!(caret.cursor_area().width > 0.0 && caret.cursor_area().height > 0.0);
}

#[test]
fn ime_query_clips_a_marked_range_collapsed_by_transform() {
    let (mut tree, id) = editor("");
    tree.node_mut(id)
        .unwrap()
        .set_bounds(Rect::new(12.0, 18.0, 160.0, 28.0))
        .unwrap();
    assert!(preedit(&mut tree, id, "あ", None));
    let mut cache = TextLayoutCache::new();
    let visible = tree.ime_query(id, &mut cache).unwrap();
    assert_eq!(
        visible.marked_range_utf16(),
        Some(Utf16Range { start: 0, end: 1 })
    );
    assert!(!visible.clipped());
    assert!(visible.cursor_area().width > 0.0 && visible.cursor_area().height > 0.0);

    tree.node_mut(id)
        .unwrap()
        .set_transform(fret_core::Transform2d {
            scale: [0.0, 1.0],
            ..Default::default()
        })
        .unwrap();
    let collapsed = tree.ime_query(id, &mut cache).unwrap();
    assert_eq!(collapsed.marked_range_utf16(), visible.marked_range_utf16());
    assert!(collapsed.clipped());
    assert_eq!(collapsed.cursor_area().width, 0.0);
    assert_eq!(collapsed.cursor_area().height, 0.0);

    assert!(tree.discard_text_preedit(id, id));
    let caret = tree.ime_query(id, &mut cache).unwrap();
    assert!(caret.marked_range_utf16().is_none());
    assert!(!caret.clipped());
    assert_eq!(caret.cursor_area().width, 0.0);
    assert!(caret.cursor_area().height > 0.0);
}
