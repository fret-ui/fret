//! Headless contract tests for platform callbacks, including delayed replies.
use fret_core::{
    ActionId, CommandDescriptor, MenuEntryKind, MenuPlacement, MenuRegistry, MenuSurfaceKind,
    NodeKind, NodeStyle, ProjectedMenu, SeatId, UiTree,
};
use fret_host::services::*;
use fret_render::{Color, Rect};

const OPEN: ActionId = ActionId(1);
const SAVE: ActionId = ActionId(2);

fn projection(kind: MenuSurfaceKind, save_enabled: bool) -> ProjectedMenu {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0., 0., 120., 100.))
        .unwrap();
    tree.commands_mut()
        .register(CommandDescriptor::new(OPEN, "Open"));
    tree.commands_mut().register(
        CommandDescriptor::new(SAVE, "Save").with_enablement(move |_, _, _| save_enabled),
    );
    let mut menus = MenuRegistry::new();
    let surface = if kind == MenuSurfaceKind::MenuBar {
        "bar"
    } else {
        "context"
    };
    menus.register_surface(surface, kind);
    for id in [OPEN, SAVE] {
        menus.place(MenuPlacement::new(
            surface,
            "file",
            0,
            MenuEntryKind::Command(id),
        ));
    }
    let context = tree
        .capture_command_context(root, SeatId::PRIMARY, Some(root))
        .unwrap();
    menus.project(
        tree.commands(),
        &tree,
        &context,
        surface,
        Some(tree.keymap()),
        tree.shortcut_platform(),
    )
}

#[test]
fn bar_deduplicates_projections_and_checks_each_callback() {
    let recording = RecordingMenuProvider::default();
    let mut bridge = NativeMenuBridge::new(recording.clone());
    let bar = projection(MenuSurfaceKind::MenuBar, true);
    let MenuSyncUpdate::Updated(first) = bridge.sync_menu_bar(&bar) else {
        panic!()
    };
    assert_eq!(
        bridge.sync_menu_bar(&projection(MenuSurfaceKind::MenuBar, true)),
        MenuSyncUpdate::Unchanged(first)
    );
    assert_eq!(recording.bars(), [(first, bar)]);
    let disabled = projection(MenuSurfaceKind::MenuBar, false);
    let MenuSyncUpdate::Updated(second) = bridge.sync_menu_bar(&disabled) else {
        panic!()
    };
    assert_ne!(first, second);
    assert_eq!(recording.bars().len(), 2);
    recording.activate(MenuActivation::new("bar", OPEN, first));
    recording.activate(MenuActivation::new("other", OPEN, second));
    recording.activate(MenuActivation::new("bar", SAVE, second));
    recording.activate(MenuActivation::new("bar", ActionId(99), second));
    recording.activate(MenuActivation::new("bar", OPEN, second));
    assert_eq!(bridge.poll_activations(), [OPEN]);
    assert!(bridge.poll_activations().is_empty());

    let replacement = RecordingMenuProvider::default();
    bridge.set_provider(replacement.clone());
    let revision = replacement.bars()[0].0;
    assert_ne!(revision, second);
    replacement.activate(MenuActivation::new("bar", OPEN, second));
    bridge.retire_surfaces();
    bridge.sync_menu_bar(&disabled);
    replacement.activate(MenuActivation::new("bar", OPEN, revision));
    assert!(bridge.poll_activations().is_empty());
}

#[test]
fn menu_context_identity_retires_identical_projection_callbacks() {
    let recording = RecordingMenuProvider::default();
    let mut bridge = NativeMenuBridge::new(recording.clone());
    let bar = projection(MenuSurfaceKind::MenuBar, true);
    let MenuSyncUpdate::Updated(first) = bridge.sync_menu_bar_for_context(11, &bar) else {
        panic!()
    };
    let MenuSyncUpdate::Updated(second) = bridge.sync_menu_bar_for_context(22, &bar) else {
        panic!()
    };
    assert_ne!(first, second);
    recording.activate(MenuActivation::new("bar", OPEN, first));
    recording.activate(MenuActivation::new("bar", OPEN, second));
    assert_eq!(bridge.poll_activations(), [OPEN]);
}

#[test]
fn menu_provider_keeps_late_revision_for_destroyed_bridge_scoped() {
    let recording = RecordingMenuProvider::default();
    let bar = projection(MenuSurfaceKind::MenuBar, true);
    let first = {
        let mut bridge = NativeMenuBridge::new(recording.clone());
        bridge.sync_menu_bar_for_context(1, &bar);
        recording.bars().last().unwrap().0
    };
    let mut second_bridge = NativeMenuBridge::new(recording.clone());
    second_bridge.sync_menu_bar_for_context(2, &bar);
    let second = recording.bars().last().unwrap().0;
    assert_ne!(first, second);
    recording.activate(MenuActivation::new("bar", OPEN, first));
    recording.activate(MenuActivation::new("bar", OPEN, second));
    assert_eq!(second_bridge.poll_activations(), [OPEN]);
}

#[test]
fn menu_provider_dismissal_retires_context_before_late_activation() {
    let recording = RecordingMenuProvider::default();
    let mut bridge = NativeMenuBridge::new(recording.clone());
    let context = projection(MenuSurfaceKind::ContextMenu, true);
    let revision = bridge.show_context_menu([20., 40.], &context).unwrap();
    recording.os_dismiss("context", revision);
    assert!(bridge.poll_activations().is_empty());
    assert!(bridge.take_context_dismissed());
    recording.activate(MenuActivation::new("context", OPEN, revision));
    assert!(bridge.poll_activations().is_empty());
}

#[test]
fn menu_bar_is_cleared_on_retirement_swap_and_drop() {
    let recording = RecordingMenuProvider::default();
    let mut bridge = NativeMenuBridge::new(recording.clone());
    let bar = projection(MenuSurfaceKind::MenuBar, true);
    bridge.sync_menu_bar(&bar);
    bridge.retire_surfaces();
    assert_eq!(recording.menu_bar_clears(), 1);
    bridge.sync_menu_bar(&bar);
    let replacement = RecordingMenuProvider::default();
    bridge.set_provider(replacement.clone());
    assert_eq!(recording.menu_bar_clears(), 2);
    drop(bridge);
    assert_eq!(replacement.menu_bar_clears(), 1);
}

#[test]
fn context_callbacks_are_specific_to_one_opening() {
    let recording = RecordingMenuProvider::default();
    let mut bridge = NativeMenuBridge::new(recording.clone());
    let context = projection(MenuSurfaceKind::ContextMenu, false);
    let bar = projection(MenuSurfaceKind::MenuBar, true);
    let anchor = [20., 40.];
    assert_eq!(
        bridge.sync_menu_bar(&context),
        MenuSyncUpdate::InvalidSurface
    );
    assert!(bridge.show_context_menu(anchor, &bar).is_none());
    assert!(bridge.show_context_menu([0., f32::NAN], &context).is_none());
    bridge.sync_menu_bar(&bar);
    let first = bridge.show_context_menu(anchor, &context).unwrap();
    assert_eq!(recording.contexts(), [(first, anchor, context.clone())]);
    bridge.dismiss_context_menu();
    bridge.dismiss_context_menu();
    assert_eq!(recording.dismissed().len(), 1);
    assert_eq!(recording.dismissed()[0].as_str(), "context");
    let second = bridge.show_context_menu(anchor, &context).unwrap();
    recording.activate(MenuActivation::new("context", OPEN, first));
    recording.activate(MenuActivation::new("context", SAVE, second));
    assert!(bridge.poll_activations().is_empty());
    for _ in 0..2 {
        recording.activate(MenuActivation::new("context", OPEN, second));
    }
    recording.activate(MenuActivation::new("bar", SAVE, recording.bars()[0].0));
    assert_eq!(bridge.poll_activations(), [OPEN, SAVE]);
    assert_eq!(recording.dismissed().len(), 2);
}

#[test]
fn dialog_requests_validate_text_and_normalize_extensions() {
    assert_eq!(
        FileDialogRequest::open_file().with_title("bad\0title"),
        Err(FileDialogError::InteriorNul)
    );
    assert!(
        FileDialogRequest::save_file()
            .with_default_name("bad\0name")
            .is_err()
    );
    assert!(
        FileDialogRequest::pick_folder()
            .with_default_directory("bad\0path")
            .is_err()
    );
    assert!(FileFilter::new("bad\0filter", ["png"]).is_err());
    assert!(FileFilter::new("", ["png"]).is_err());
    assert!(FileFilter::new("Images", std::iter::empty::<&str>()).is_err());
    for invalid in ["", ".png", "*", "*.png", "p\0ng", "a/b", "a;b"] {
        assert!(FileFilter::new("Images", [invalid]).is_err());
    }
    let request = FileDialogRequest::save_file()
        .with_title("Export")
        .unwrap()
        .with_default_name("scene.fret")
        .unwrap()
        .with_default_directory("scenes")
        .unwrap()
        .with_filter(FileFilter::new("Documents", ["FRET", "Json"]).unwrap());
    assert_eq!(request.kind(), FileDialogKind::Save);
    assert_eq!(request.default_name(), Some("scene.fret"));
    assert_eq!(request.title(), Some("Export"));
    assert_eq!(
        request.default_directory(),
        Some(std::path::Path::new("scenes"))
    );
    assert_eq!(request.filters()[0].extensions(), &["fret", "json"]);
}

#[test]
fn dialog_outcomes_validate_cardinality_and_paths() {
    use FileDialogOutcome::{Cancelled, Error, Selected};
    let queue = QueuedFileDialogProvider::default();
    let mut dialogs = FileDialogService::new(queue.clone());
    let pair = Selected(vec!["scene.fret".into(), "data.json".into()]);
    for request in [
        FileDialogRequest::open_file(),
        FileDialogRequest::save_file(),
        FileDialogRequest::pick_folder(),
    ] {
        let id = dialogs.open(&request).unwrap();
        queue.complete(id, pair.clone());
        assert!(matches!(
            dialogs.poll_outcomes().as_slice(),
            [(_, Error(_))]
        ));
    }
    let multiple = dialogs.open(&FileDialogRequest::open_files()).unwrap();
    let empty = dialogs.open(&FileDialogRequest::open_file()).unwrap();
    queue.complete(multiple, pair.clone());
    queue.complete(empty, Selected(vec![]));
    assert_eq!(
        dialogs.poll_outcomes(),
        [(multiple, pair), (empty, Cancelled)]
    );
    for path in ["", "bad\0name"] {
        let id = dialogs.open(&FileDialogRequest::open_files()).unwrap();
        queue.complete(id, Selected(vec!["ok".into(), path.into()]));
        assert!(matches!(
            dialogs.poll_outcomes().as_slice(),
            [(_, Error(_))]
        ));
    }
}

#[test]
fn cancelled_duplicate_and_unknown_dialog_completions_are_discarded() {
    let queue = QueuedFileDialogProvider::default();
    let mut dialogs = FileDialogService::with_capacity(queue.clone(), 1);
    let request = FileDialogRequest::open_file();
    let first = dialogs.open(&request).unwrap();
    assert_eq!(dialogs.open(&request), Err(FileDialogError::Capacity));
    assert!(dialogs.cancel(first));
    assert!(!dialogs.cancel(first));
    let next = dialogs.open(&request).unwrap();
    assert!(first < next);
    let selected = FileDialogOutcome::Selected(vec!["scene.fret".into()]);
    queue.complete(first, selected.clone());
    queue.complete(next, selected.clone());
    queue.complete(next, FileDialogOutcome::Cancelled);
    assert_eq!(dialogs.poll_outcomes(), [(next, selected)]);
    let last = dialogs.open(&request).unwrap();
    dialogs.cancel_all();
    assert_eq!(queue.cancelled(), [first, last]);
    queue.complete(last, FileDialogOutcome::Cancelled);
    assert!(dialogs.poll_outcomes().is_empty());
    assert_eq!(dialogs.pending_count(), 0);
}

#[test]
fn dialog_provider_keeps_late_completion_for_destroyed_service_scoped() {
    let queue = QueuedFileDialogProvider::default();
    let request = FileDialogRequest::open_file();
    let first = FileDialogService::new(queue.clone())
        .open(&request)
        .unwrap();
    drop(FileDialogService::new(QueuedFileDialogProvider::default()));
    let mut second_service = FileDialogService::new(queue.clone());
    let second = second_service.open(&request).unwrap();
    assert_ne!(first, second);
    let selected = FileDialogOutcome::Selected(vec!["scene.fret".into()]);
    queue.complete(first, selected.clone());
    queue.complete(second, selected.clone());
    assert_eq!(second_service.poll_outcomes(), [(second, selected)]);
}

#[test]
fn sampling_supersedes_and_cancels_by_generation() {
    use EyedropperOutcome::{Cancelled, Sampled};
    let mock = MockEyedropperProvider::default();
    let mut service = EyedropperService::new(mock.clone());
    let first = service.begin().unwrap();
    let second = service.begin().unwrap();
    assert!(second > first);
    assert_eq!(mock.started(), [first, second]);
    let color = Color {
        r: 1.5,
        g: 0.4,
        b: 0.3,
        a: 1.0,
    };
    mock.complete(first, Cancelled);
    mock.complete(second, Sampled(Color { a: 2., ..color }));
    assert_eq!(service.poll(), Some(Sampled(color)));
    assert_eq!(service.active(), None);
    let last = service.begin().unwrap();
    service.cancel();
    mock.complete(last, Sampled(color));
    assert_eq!(service.poll(), None);
    assert_eq!(mock.cancelled(), [first, last]);
    for invalid in [
        Color {
            r: f32::NAN,
            ..color
        },
        Color {
            a: f32::INFINITY,
            ..color
        },
    ] {
        let id = service.begin().unwrap();
        mock.complete(id, Sampled(invalid));
        assert_eq!(service.poll(), Some(Cancelled));
        assert_eq!(service.active(), None);
    }
}

#[test]
fn eyedropper_provider_keeps_late_completion_for_destroyed_service_scoped() {
    let provider = MockEyedropperProvider::default();
    let first = {
        let mut service = EyedropperService::new(provider.clone());
        service.begin().unwrap()
    };
    let mut second_service = EyedropperService::new(provider.clone());
    let second = second_service.begin().unwrap();
    assert_ne!(first, second);
    let color = Color {
        r: 0.2,
        g: 0.4,
        b: 0.6,
        a: 1.0,
    };
    provider.complete(first, EyedropperOutcome::Sampled(color));
    provider.complete(second, EyedropperOutcome::Sampled(color));
    assert_eq!(
        second_service.poll(),
        Some(EyedropperOutcome::Sampled(color))
    );
}

#[test]
fn default_services_signal_unavailability_once() {
    let mut services = PlatformServices::default();
    assert!(
        services
            .menu()
            .show_context_menu([0., 0.], &projection(MenuSurfaceKind::ContextMenu, true))
            .is_none()
    );
    let dialogs = services.file_dialog();
    let id = dialogs.open(&FileDialogRequest::open_file()).unwrap();
    assert_eq!(
        dialogs.poll_outcomes(),
        [(id, FileDialogOutcome::Unavailable)]
    );
    assert!(dialogs.poll_outcomes().is_empty());
    let sampling = services.eyedropper();
    assert_eq!(sampling.begin(), None);
    assert_eq!(sampling.poll(), Some(EyedropperOutcome::Unavailable));
    assert_eq!(sampling.poll(), None);
}
