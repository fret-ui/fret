use fret_core::{InputDeviceId, NodeId, PointerId, UiTree};

pub(super) fn claims_pointer(
    tree: &UiTree,
    root: NodeId,
    (device, pointer): (InputDeviceId, PointerId),
    local: [f32; 2],
) -> bool {
    tree.pointer_capture_for_device(device, pointer).is_some()
        || tree.has_interactive_modal(root)
        || tree.hit_test(root, local).is_some()
}
