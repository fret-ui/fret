use std::path::PathBuf;
use std::time::Instant;

use fret_base::BaseRuntime;
use fret_core::input::{DragKindId, DropTarget};
use fret_core::text::TextLayoutCache;
use fret_core::{
    InputEvent, InputResponse, NodeId, NodeKind, NodeStyle, PseudoState, UiAction, UiTree,
    layout::Length,
};
use fret_data::DataStore;
use winit::{data_transfer::DataTransferId, dpi::PhysicalPosition, event_loop::AsyncRequestSerial};

use super::{DROP_TIMEOUT, FileDrag, FileHover, MAX_SUBMITTED_DROPS};
use crate::SurfaceId;
use crate::session::driver::FileDropTarget;
use crate::session::input::surface_input;
use crate::session::{HostApp, HostedSurface, SurfaceCoordinates, frame_input};

fn file_drop_surface() -> (HostedSurface, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(90.0);
            style.height = Length::Px(60.0);
        }),
    );
    let zone = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(40.0);
                style.height = Length::Px(40.0);
            }),
        )
        .unwrap();
    tree.set_drop_target(
        zone,
        Some(DropTarget {
            accepts: [DragKindId::EXTERNAL_FILES].into_iter().collect(),
            zones: Default::default(),
            allow_ui_descendant: false,
        }),
    );
    (
        HostedSurface::new(tree, DataStore::new(), BaseRuntime::default(), root),
        zone,
    )
}

fn dispatch(
    ui: &mut HostedSurface,
    text: &mut TextLayoutCache,
    metrics: SurfaceCoordinates,
    event: InputEvent,
) -> InputResponse {
    struct App;
    impl HostApp for App {}

    let input = frame_input(ui.root, metrics.surface(), 0.0);
    ui.prepare_input_layout(SurfaceId::ROOT, &event, input, text, &mut App)
        .unwrap();
    surface_input(ui, &event, |_| {
        panic!("a file drag must never use the clipboard")
    })
}

#[test]
fn native_file_batch_drops_every_path_at_the_release_point_in_logical_pixels() {
    let (mut ui, zone) = file_drop_surface();
    let mut text = TextLayoutCache::new();
    let metrics = SurfaceCoordinates::new([270, 180], 2.0, 1.5);
    let mut files = FileDrag::default();
    let paths = [PathBuf::from("outline.fret"), PathBuf::from("花.png")];
    let id = DataTransferId::from_raw(1);
    let request = AsyncRequestSerial::get();
    files.begin(id, request, Some(PhysicalPosition::new(240.0, 60.0)));
    files.received(id, request, || Ok(paths.to_vec()));
    let point = metrics.logical(files.cursor().unwrap().into());
    let hover = files.drain_hover(Some(point)).unwrap().into_event();
    assert_eq!(
        hover,
        InputEvent::ExternalFileHover {
            paths: paths.to_vec(),
            point: [80.0, 20.0]
        }
    );
    assert_ne!(
        dispatch(&mut ui, &mut text, metrics, hover).target,
        Some(zone)
    );
    assert!(files.drain_hover(Some(point)).is_none());

    files.position(id, PhysicalPosition::new(60.0, 90.0));
    let cursor = files.drop_position(id).unwrap();
    files.drop_offer(
        id,
        FileDropTarget::capture_test_window(&mut ui, metrics.mapping(), cursor),
        Instant::now(),
    );
    let (target, paths_from_offer) = files.take_drop().unwrap();
    let point = target.point();
    let event = InputEvent::ExternalFileDrop {
        paths: paths_from_offer,
        point,
    };
    assert_eq!(point, [20.0, 30.0]);
    assert_eq!(
        dispatch(&mut ui, &mut text, metrics, event).target,
        Some(zone)
    );
    assert_eq!(
        files.drain_hover(None).map(FileHover::into_event),
        Some(InputEvent::ExternalFileLeave)
    );
    assert!(!files.pending());
    let actions = ui.tree.drain_actions().collect::<Vec<_>>();
    assert_eq!(
        actions,
        [UiAction::ExternalFileDrop {
            target: zone,
            paths: paths.to_vec(),
            surface: ui.surface_origin(),
        }]
    );
    let json = serde_json::to_string(&actions).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<UiAction>>(&json).unwrap(),
        actions
    );
}

#[test]
fn native_file_leave_clears_the_hover_without_dropping() {
    let (mut ui, zone) = file_drop_surface();
    let mut text = TextLayoutCache::new();
    let metrics = SurfaceCoordinates::new([270, 180], 2.0, 1.5);
    let paths = [PathBuf::from("outline.fret"), PathBuf::from("花.png")];
    let mut files = FileDrag::default();
    let id = DataTransferId::from_raw(1);
    let request = AsyncRequestSerial::get();
    files.begin(id, request, Some(PhysicalPosition::new(36.0, 54.0)));
    files.received(id, request, || Ok(paths.to_vec()));
    let hover = files.drain_hover(Some([12.0, 18.0])).unwrap().into_event();
    assert_eq!(
        dispatch(&mut ui, &mut text, metrics, hover).target,
        Some(zone)
    );
    assert!(ui.tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));

    files.leave_offer(id);
    let leave = files.drain_hover(None).unwrap().into_event();
    assert_eq!(leave, InputEvent::ExternalFileLeave);
    let _ = dispatch(&mut ui, &mut text, metrics, leave);
    assert!(!ui.tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));

    files.drop_offer(id, None, Instant::now());
    files.received(id, request, || {
        panic!("a retired transfer must not read its payload")
    });
    assert!(files.take_drop().is_none());
    assert!(ui.tree.drain_actions().next().is_none());
    assert!(!files.pending());
}

#[test]
fn native_file_drop_waits_for_its_matching_async_result() {
    let mut files = FileDrag::default();
    let old = DataTransferId::from_raw(1);
    let current = DataTransferId::from_raw(2);
    let stale = AsyncRequestSerial::get();
    let request = AsyncRequestSerial::get();
    files.begin(old, stale, None);
    files.leave_offer(old);
    files.begin(current, request, None);
    let position = PhysicalPosition::new(20.0, 30.0);
    files.position(current, position);
    let (mut ui, _) = file_drop_surface();
    let metrics = SurfaceCoordinates::new([90, 60], 1.0, 1.0);
    layout_file_drop_surface(&mut ui, metrics);
    files.drop_offer(
        current,
        FileDropTarget::capture_test_window(&mut ui, metrics.mapping(), position),
        Instant::now(),
    );
    files.position(current, PhysicalPosition::new(65.0, 45.0));
    files.leave_offer(current);
    files.received(old, request, || panic!("wrong transfer"));
    files.received(current, stale, || panic!("wrong request"));
    files.received(current, request, || {
        Err(std::io::ErrorKind::WouldBlock.into())
    });
    assert!(files.take_drop().is_none());
    assert!(files.cursor().is_none());

    let paths = vec![PathBuf::from("outline.fret")];
    files.received(current, request, || Ok(paths.clone()));
    files.received(current, request, || panic!("duplicate payload"));
    let (target, received) = files.take_drop().unwrap();
    assert_eq!(target.point(), [20.0, 30.0]);
    assert_eq!(received, paths);
    assert!(!files.pending());
}

#[test]
fn overlapping_native_file_drops_settle_independently() {
    for in_same_batch in [false, true] {
        let mut files = FileDrag::default();
        let (mut ui, _) = file_drop_surface();
        let metrics = SurfaceCoordinates::new([90, 60], 1.0, 1.0);
        layout_file_drop_surface(&mut ui, metrics);
        let id = DataTransferId::from_raw(1);
        let first = AsyncRequestSerial::get();
        let second = AsyncRequestSerial::get();
        let mut submit = |files: &mut FileDrag, serial, x| {
            let position = PhysicalPosition::new(x, 20.0);
            files.begin(id, serial, Some(position));
            files.drop_offer(
                id,
                FileDropTarget::capture_test_window(&mut ui, metrics.mapping(), position),
                Instant::now(),
            );
        };
        submit(&mut files, first, 16.0);
        if in_same_batch {
            files.received(id, first, || Ok(vec!["first.fret".into()]));
        }
        submit(&mut files, second, 24.0);
        files.received(id, second, || Ok(vec!["second.fret".into()]));
        let mut settle = |name: &str, x| {
            let (target, paths) = files.take_drop().unwrap();
            assert_eq!(paths, [PathBuf::from(name)]);
            assert_eq!(target.point(), [x, 20.0]);
        };
        if in_same_batch {
            settle("first.fret", 16.0);
        }
        settle("second.fret", 24.0);
        if !in_same_batch {
            assert!(files.take_drop().is_none());
            files.received(id, first, || Ok(vec!["first.fret".into()]));
            let (target, paths) = files.take_drop().unwrap();
            assert_eq!(target.point(), [16.0, 20.0]);
            assert_eq!(paths, [PathBuf::from("first.fret")]);
        }
        files.received(id, first, || {
            panic!("a completed request must not read again")
        });
        assert!(files.take_drop().is_none());
    }
}

#[test]
fn submitted_file_drops_evict_oldest_and_retire_on_deadline_or_platform_failure() {
    let mut files = FileDrag::default();
    let (mut ui, zone) = file_drop_surface();
    let metrics = SurfaceCoordinates::new([90, 60], 1.0, 1.0);
    layout_file_drop_surface(&mut ui, metrics);
    let now = Instant::now();
    let cursor = PhysicalPosition::new(20.0, 30.0);
    let id = DataTransferId::from_raw(1);
    let mut submit = |files: &mut FileDrag, at| {
        let serial = AsyncRequestSerial::get();
        files.begin(id, serial, Some(cursor));
        files.drop_offer(
            id,
            FileDropTarget::capture_test_window(&mut ui, metrics.mapping(), cursor),
            at,
        );
        serial
    };
    let oldest = submit(&mut files, now);
    let later = now + std::time::Duration::from_millis(1);
    let retained: Vec<_> = (0..MAX_SUBMITTED_DROPS)
        .map(|_| submit(&mut files, later))
        .collect();
    assert_eq!(files.submitted.len(), MAX_SUBMITTED_DROPS);
    files.received(id, oldest, || panic!("evicted result was decoded"));
    let deadline = later + DROP_TIMEOUT;
    assert_eq!(
        files.prune_submitted(now + DROP_TIMEOUT, |_| true),
        Some(deadline)
    );

    files.received(id, retained[0], || {
        Err(std::io::ErrorKind::BrokenPipe.into())
    });
    files.received(id, retained[0], || panic!("failed result was decoded"));
    assert_eq!(files.submitted.len(), MAX_SUBMITTED_DROPS - 1);
    assert_eq!(
        files.prune_submitted(deadline, |_| panic!("expired target was checked")),
        None
    );
    files.received(id, retained[1], || panic!("expired result was decoded"));

    let serial = submit(&mut files, deadline);
    assert!(ui.tree.remove_subtree(zone));
    assert_eq!(
        files.prune_submitted(deadline, |target| target.is_live_in(&ui)),
        None
    );
    files.received(id, serial, || panic!("retired target read its result"));
    assert!(files.take_drop().is_none());
}

fn layout_file_drop_surface(ui: &mut HostedSurface, metrics: SurfaceCoordinates) {
    let event = InputEvent::ExternalFileHover {
        paths: Vec::new(),
        point: [0.0; 2],
    };
    dispatch(ui, &mut TextLayoutCache::new(), metrics, event);
}

#[derive(Debug)]
struct UriList(PathBuf);

impl winit::data_transfer::TypedData for UriList {
    fn type_(&self) -> &dyn winit::data_transfer::TransferType {
        static URI_LIST: winit::data_transfer::TypeHint = winit::data_transfer::TypeHint::UriList;
        &URI_LIST
    }

    fn try_read(&self) -> Option<Box<dyn std::io::BufRead>> {
        None
    }

    fn try_as_uris(&self) -> std::io::Result<Vec<String>> {
        Ok(vec![url::Url::from_file_path(&self.0).unwrap().to_string()])
    }

    fn try_as_string(&self) -> std::io::Result<String> {
        unreachable!()
    }
}

#[test]
fn compositor_local_drag_renegotiates_on_motion_and_late_uris_then_retires() {
    use crate::session::driver::native_shutdown::NoWindows;
    use winit::{event::WindowEvent, event_loop::DndAction};

    let metrics = SurfaceCoordinates::new([180, 120], 2.0, 1.0);
    let (mut ui, zone) = file_drop_surface();
    layout_file_drop_surface(&mut ui, metrics);
    let channel = ui.tree.intern_state_attr_channel("files");
    ui.tree
        .set_state_attr(zone, channel, "data-accept", Some(".png"));
    let id = DataTransferId::from_raw(42);
    let inside = PhysicalPosition::new(30.0, 30.0);
    let outside = PhysicalPosition::new(120.0, 30.0);
    let motion = |position| WindowEvent::DragPosition {
        id,
        position,
        proposed_action: None,
    };
    let receive = |serial, name: &str| WindowEvent::DataTransferReceived {
        id,
        serial,
        value: std::sync::Arc::new(UriList(std::env::current_dir().unwrap().join(name))),
    };
    let route = |ui: &crate::session::HostedSurface, files: &mut FileDrag, event: WindowEvent| {
        let offer = files.negotiation(&event);
        super::winit_file_drag(&NoWindows, files, event, true);
        offer.map(|offer| {
            let target = files
                .drop_position(offer)
                .map(|cursor| (ui, metrics.logical(cursor.into())));
            files.actions(offer, target).first().copied()
        })
    };
    let copy = Some(Some(DndAction::Copy));
    let reject = Some(None);
    let mut files = FileDrag::default();
    let serial = AsyncRequestSerial::get();
    assert_eq!(
        files.negotiation(&WindowEvent::DragEntered {
            id,
            position: Some(inside)
        }),
        Some(id)
    );
    files.begin(id, serial, Some(inside));
    assert_eq!(route(&ui, &mut files, motion(inside)), copy);
    assert_eq!(route(&ui, &mut files, receive(serial, "notes.txt")), reject);
    assert_eq!(route(&ui, &mut files, motion(inside)), reject);
    let next = AsyncRequestSerial::get();
    files.begin(id, next, None);
    assert_eq!(route(&ui, &mut files, receive(serial, "old.png")), None);
    assert_eq!(route(&ui, &mut files, motion(outside)), reject);
    assert_eq!(route(&ui, &mut files, receive(next, "image.png")), reject);
    assert_eq!(route(&ui, &mut files, motion(inside)), copy);
    assert!(files.publish_action(id, Some(DndAction::Copy)));
    ui.tree.set_pseudo_state(zone, PseudoState::DISABLED, true);
    assert_eq!(
        files.action_with_tentative(id, Some((&ui, metrics.logical(inside.into()))), false),
        None
    );
    assert!(files.publish_action(id, None));
    ui.tree.set_pseudo_state(zone, PseudoState::DISABLED, false);
    assert_eq!(
        files.action_with_tentative(id, Some((&ui, metrics.logical(inside.into()))), false),
        Some(DndAction::Copy)
    );
    assert!(files.publish_action(id, Some(DndAction::Copy)));
    assert_eq!(route(&ui, &mut files, motion(outside)), reject);
    assert_eq!(route(&ui, &mut files, motion(inside)), copy);
    assert!(files.drain_hover(Some([15.0, 15.0])).is_some());
    assert_eq!(route(&ui, &mut files, WindowEvent::DragLeft { id }), None);
    assert!(matches!(files.drain_hover(None), Some(FileHover::Leave)));
    assert_eq!(route(&ui, &mut files, receive(next, "late.png")), None);
    assert_eq!(route(&ui, &mut files, motion(inside)), None);
    assert!(files.cursor().is_none());
    assert!(!files.pending());
}

#[test]
fn a_late_leave_or_uri_from_another_window_cannot_retarget_the_drag() {
    use winit::event_loop::DndAction;

    let id = DataTransferId::from_raw(51);
    let cursor = PhysicalPosition::new(30.0, 30.0);
    let window = |scale, accept: &str| {
        let metrics = SurfaceCoordinates::new([180, 120], scale, 1.0);
        let (mut ui, zone) = file_drop_surface();
        layout_file_drop_surface(&mut ui, metrics);
        let channel = ui.tree.intern_state_attr_channel("files");
        ui.tree
            .set_state_attr(zone, channel, "data-accept", Some(accept));
        (ui, metrics.logical(cursor.into()))
    };
    let (first, point) = window(1.0, ".png");
    let (second, other_point) = window(2.0, ".txt");
    let mut outgoing = FileDrag::default();
    let mut incoming = FileDrag::default();
    let old = AsyncRequestSerial::get();
    let new = AsyncRequestSerial::get();
    let paths = || Ok(vec![PathBuf::from("image.png")]);
    outgoing.begin(id, old, Some(cursor));
    outgoing.received(id, old, paths);
    assert_eq!(
        outgoing.actions(id, Some((&first, point))),
        &[DndAction::Copy]
    );
    assert!(matches!(
        outgoing.drain_hover(Some(point)),
        Some(FileHover::Move { .. })
    ));

    outgoing.leave();
    incoming.begin(id, new, Some(cursor));
    let target = Some((&second, other_point));
    assert_eq!(incoming.actions(id, target), &[DndAction::Copy]);
    outgoing.leave_offer(id);
    incoming.received(id, old, || panic!("a foreign serial was decoded"));
    assert!(matches!(outgoing.drain_hover(None), Some(FileHover::Leave)));
    assert!(!outgoing.pending());
    incoming.received(id, new, paths);
    assert!(incoming.actions(id, target).is_empty());
    assert_eq!(incoming.cursor(), Some(cursor));
    incoming.leave_offer(id);
    assert!(!incoming.pending());
}

#[cfg(unix)]
#[test]
fn file_action_round_trips_non_unicode_unix_paths() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let action = UiAction::ExternalFileDrop {
        target: Default::default(),
        surface: UiTree::new().surface_origin(Default::default()),
        paths: vec![PathBuf::from(OsString::from_vec(
            b"invalid-\xff.txt".to_vec(),
        ))],
    };
    let encoded = serde_json::to_string(&action).unwrap();
    assert_eq!(serde_json::from_str::<UiAction>(&encoded).unwrap(), action);
}

#[cfg(windows)]
#[test]
fn file_action_round_trips_unpaired_windows_surrogates() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let action = UiAction::ExternalFileDrop {
        target: Default::default(),
        surface: UiTree::new().surface_origin(Default::default()),
        paths: vec![PathBuf::from(OsString::from_wide(&[
            0xd800,
            u16::from(b'x'),
        ]))],
    };
    let encoded = serde_json::to_string(&action).unwrap();
    assert_eq!(serde_json::from_str::<UiAction>(&encoded).unwrap(), action);
}
