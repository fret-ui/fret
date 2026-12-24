use fret_core::{NodeKind, NodeStyle, UiTree, semantics::SemanticsFlags, text::TextEditConfig};
use smol_str::SmolStr;

#[test]
fn cold_mount_secret_editor_never_populates_node_kind_text() {
    use fret_core::semantics::SemanticsNode;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let id = tree.spawn(NodeKind::Text(SmolStr::default()), NodeStyle::default());
    tree.append_child(root, id).unwrap();
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|node| node.flags = SemanticsFlags::SECRET),
        ))
        .unwrap();
    assert!(tree.text_edit(id).is_none());
    assert!(
        tree.set_secret_editor_text(id, "cold-mount-api-key-0123456789abcdef")
            .unwrap()
    );
    assert_eq!(tree.kind(id), Some(&NodeKind::Text(SmolStr::default())));
    assert_eq!(tree.text_content(id).map(|c| c.as_str()), Some(""));
    assert_eq!(
        tree.text_edit(id).unwrap().draft(),
        "cold-mount-api-key-0123456789abcdef"
    );
    tree.set_text_input(id, Some(TextEditConfig::default()));
    assert_eq!(tree.kind(id), Some(&NodeKind::Text(SmolStr::default())));
    assert_eq!(tree.text_content(id).map(|c| c.as_str()), Some(""));
    assert_eq!(
        tree.text_edit(id).unwrap().draft(),
        "cold-mount-api-key-0123456789abcdef"
    );
}
