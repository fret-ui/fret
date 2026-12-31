use fret_base::BaseRuntime;
use fret_core::{ChangeSource, ClipboardIntent, ClipboardRequest, NodeId, SeatId, UiTree};
use fret_data::DataStore;

/// Synchronous `ClipboardEvent.clipboardData` access within a native copy, cut or paste.
pub trait ClipboardEventData {
    /// Read plain text when the clipboard event permits access.
    fn read_text(&mut self) -> Option<String>;
    /// Write plain text and report whether the browser accepted it.
    fn write_text(&mut self, text: &str) -> bool;
}

/// Handles a native DOM clipboard event against a raw [`UiTree`].
/// Prevent its default action when this returns true.
/// A cut is applied only after a successful write, using the request's editor revision.
///
/// Hosts running a [`BaseRuntime`] should prefer [`native_clipboard_with_controls`] so pastes
/// run controller filtering (such as `PinInput` pattern normalization) and notify text-edited
/// controllers when the draft revision advances.
pub fn native_clipboard(
    tree: &mut UiTree,
    root: NodeId,
    intent: ClipboardIntent,
    clipboard: &mut impl ClipboardEventData,
) -> bool {
    native_clipboard_for_seat(tree, root, SeatId::PRIMARY, intent, clipboard)
}

/// Handles a native clipboard event for the editor owned by `seat`.
pub fn native_clipboard_for_seat(
    tree: &mut UiTree,
    root: NodeId,
    seat: SeatId,
    intent: ClipboardIntent,
    clipboard: &mut impl ClipboardEventData,
) -> bool {
    let Some(request) = tree.request_clipboard_for_seat(root, seat, intent) else {
        return false;
    };
    match intent {
        ClipboardIntent::Paste => clipboard
            .read_text()
            .is_some_and(|text| tree.apply_clipboard_paste(request, &text)),
        ClipboardIntent::Copy | ClipboardIntent::Cut => {
            let written = tree
                .clipboard_text(request)
                .is_some_and(|text| clipboard.write_text(text));
            if written && intent == ClipboardIntent::Cut {
                let _ = tree.confirm_clipboard_cut(request);
            }
            written
        }
    }
}

/// Handles a native DOM clipboard event through [`BaseRuntime`], routing pastes via
/// [`BaseRuntime::apply_clipboard_paste`] and notifying controllers via
/// [`BaseRuntime::notify_text_edited`] when the editor's content revision advances.
/// Prevent the DOM event's default action when this returns true.
pub fn native_clipboard_with_controls(
    controls: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    root: NodeId,
    intent: ClipboardIntent,
    clipboard: &mut impl ClipboardEventData,
) -> bool {
    native_clipboard_with_controls_for_seat(
        controls,
        tree,
        store,
        root,
        SeatId::PRIMARY,
        intent,
        clipboard,
    )
}

/// Handles a native clipboard event through controls for the editor owned by `seat`.
pub fn native_clipboard_with_controls_for_seat(
    controls: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    root: NodeId,
    seat: SeatId,
    intent: ClipboardIntent,
    clipboard: &mut impl ClipboardEventData,
) -> bool {
    let Some(request) = tree.request_clipboard_for_seat(root, seat, intent) else {
        return false;
    };
    let target = request.target();
    let before = tree.text_edit(target).map(|edit| edit.content_revision());
    let handled = match intent {
        ClipboardIntent::Paste => clipboard
            .read_text()
            .is_some_and(|text| controls.apply_clipboard_paste(tree, request, &text)),
        ClipboardIntent::Copy | ClipboardIntent::Cut => {
            let written = tree
                .clipboard_text(request)
                .is_some_and(|text| clipboard.write_text(text));
            if written && intent == ClipboardIntent::Cut {
                let _ = tree.confirm_clipboard_cut(request);
            }
            written
        }
    };
    if handled
        && before.is_some_and(|revision| {
            tree.text_edit(target)
                .is_some_and(|edit| edit.content_revision() != revision)
        })
    {
        controls.notify_text_edited(tree, store, root, target, ChangeSource::Keyboard);
    }
    handled
}

/// Runs Fret dispatch and starts a clipboard operation in the same user-activated DOM handler.
/// Read `navigator.userActivation.isActive` at the call site. The `begin` callback can start
/// a browser promise immediately. On completion, apply paste or confirm cut with the captured
/// request so a late reply cannot change a different document, selection, or recycled row.
pub fn dispatch_activated_clipboard<T>(
    tree: &mut UiTree,
    user_activation: bool,
    dispatch: impl FnOnce(&mut UiTree) -> Option<ClipboardRequest>,
    begin: impl FnOnce(&mut UiTree, ClipboardRequest) -> T,
) -> Option<T> {
    dispatch_activated_clipboard_for_seat(
        tree,
        SeatId::PRIMARY,
        user_activation,
        |tree, _seat| dispatch(tree),
        begin,
    )
}

/// Starts a clipboard operation for a specific seat during a user-activated DOM event.
pub fn dispatch_activated_clipboard_for_seat<T>(
    tree: &mut UiTree,
    seat: SeatId,
    user_activation: bool,
    dispatch: impl FnOnce(&mut UiTree, SeatId) -> Option<ClipboardRequest>,
    begin: impl FnOnce(&mut UiTree, ClipboardRequest) -> T,
) -> Option<T> {
    if !user_activation {
        return None;
    }
    let request = dispatch(tree, seat)?;
    Some(begin(tree, request))
}
