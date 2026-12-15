use fret_base::BaseRuntime;
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, UiTree,
    input::PointerPhase,
};
use fret_data::{DataStore, parse_blueprint, patch::MountedBlueprint};

pub(crate) fn mount(
    source: &str,
    template: &str,
    mut store: DataStore,
) -> (BaseRuntime, UiTree, DataStore, MountedBlueprint) {
    let mut tree = UiTree::new();
    let mut base = BaseRuntime::default();
    let mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            template,
            Default::default(),
        )
        .unwrap();
    (base, tree, store, mount)
}

pub(crate) fn center(tree: &UiTree, node: NodeId) -> [f32; 2] {
    let bounds = tree.visual_bounds(node).unwrap();
    [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ]
}

pub(crate) fn key_down(key: KeyCode) -> InputEvent {
    modified_key_down(key, Default::default())
}

pub(crate) fn modified_key_down(key: KeyCode, modifiers: Modifiers) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, modifiers),
        repeat: false,
    }
}

pub(crate) fn click_events(point: [f32; 2]) -> [InputEvent; 2] {
    [
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point),
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point),
    ]
}

pub(crate) fn cancel_middle_during_primary_capture(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    surface: NodeId,
    point: [f32; 2],
) {
    use fret_core::input::{InputRoutingVerdict, PhysicalSequenceId, PointerSequenceKey};

    let id = PointerId::Mouse;
    let token = tree.controller_capture_token(id).unwrap();
    let key = PointerSequenceKey {
        device: Default::default(),
        pointer: id,
        button: PointerButton::Middle,
        sequence: PhysicalSequenceId(42),
    };
    for event in [
        PointerPhase::Down(key.button).at(id, point),
        InputEvent::PointerCancel { id },
    ] {
        let cancel = matches!(event, InputEvent::PointerCancel { .. });
        let response = base.dispatch_for_pointer(
            tree,
            store,
            surface,
            event,
            Default::default(),
            (None, Some(key)),
        );
        assert!(!response.suppressed);
        if cancel {
            assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
        }
        assert_eq!(tree.controller_capture_token(id), Some(token));
    }
}
