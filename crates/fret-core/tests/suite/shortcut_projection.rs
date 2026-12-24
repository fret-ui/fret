use fret_core::{ActionId, CommandDescriptor, KeyBinding, KeyChord, SeatId, UiTree};
use fret_core::{KeyCode, KeyStroke, NodeKind, NodeStyle, ShortcutStroke};

#[test]
fn disabled_labels_follow_remaps_without_adding_an_input_route() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let action = ActionId(1);
    tree.commands_mut().register(
        CommandDescriptor::new(action, "Rename")
            .with_shortcut_hint("F2")
            .with_enablement(|_, _, _| false),
    );
    let context = tree
        .capture_command_context(root, SeatId::PRIMARY, None)
        .unwrap();
    let chord = |number| {
        KeyChord::single(ShortcutStroke {
            primary: false,
            stroke: KeyStroke::logical(KeyCode::Function(number), Default::default()),
        })
    };
    let check = |tree: &UiTree, expected: &str| {
        let row = tree.project_command(action, &context, None).unwrap();
        assert_eq!(row.declared_shortcut(), Some(expected));
        assert_eq!(row.shortcut(), None);
        assert!(tree.effective_command_shortcut(action, &context).is_none());
    };
    check(&tree, "F2");
    let token = tree
        .keymap_mut()
        .bind_tracked(KeyBinding::new(chord(3), action));
    check(&tree, "F3");
    assert!(tree.commands_mut().remap(action, Some(chord(4))));
    check(&tree, "F4");
    assert!(tree.keymap_mut().unbind(token));
    check(&tree, "F2");
}
