use fret_core::layout::ViewportMetrics;
use fret_core::text::TextLayoutCache;
use fret_core::{CursorIcon, InputEvent, PointerId, UiTree};
use fret_data::frame::SurfaceFrameInput;
use fret_render::DrawList;

use super::super::redraw_after_frame;
use super::helpers::{MountedApp, SURFACE, external_widget, mount_controls};
use crate::session::{ClipboardService, HostApp, HostedSurface, RedrawPolicy, UiSurfaceRuntime};

fn tree_view_fixture() -> (
    HostedSurface,
    MountedApp,
    SurfaceFrameInput,
    fret_base::ControlId,
) {
    let (mut ui, app, input) = mount_controls(
        r#"
        @fret(1)

        action rename(key: RowKey, label: String)

        component Outline() wraps headless::TreeView {
            event rename(key: RowKey, label: String)

            col &outline(
                key: "outline",
                row_height: 20,
                row_template: "Row",
                row_capacity: 8,
                w: 120dp,
                h: 60dp,
            ) {
                scroll_view &rows(key: "rows", axis: .y, w: 120dp, h: 60dp) as part viewport {
                    host_slot &content(key: "content", w: 120dp, h: .fit) @wire(headless::TreeView::Content) as part content
                }
            }
        }

        export component Main() {
            Outline {
                on rename(key: row, label: label) => emit rename(key: row, label: label)
            }
        }

        export component Row() wraps headless::TreeView::Item {
            state row_key: RowKey = 0u64
            state label: String = ""

                row(w: 120dp, h: 20dp) as export part item: Skin<Paint> {
                    text_input &rename(
                        key: "rename", w: 100dp, h: 20dp, select_all_on_focus: true, clear_on_escape: false,
                    )
                        @wire(headless::TreeView::Input) as export part input: Skin<Paint, Typography>
            }
        }
        "#,
    );
    let outline = ui.tree.find_by_key(ui.root, "outline").unwrap();
    let control = ui.controls.control(outline).unwrap();
    ui.controls
        .set_tree_view_rows_by_key(
            &mut ui.tree,
            &mut ui.store,
            control,
            (0..100).map(|index| {
                fret_base::TreeRow::new_typed(
                    fret_base::RowKey::Uint(index),
                    format!("Row {index}"),
                )
            }),
        )
        .unwrap();
    (ui, app, input, control)
}

struct VirtualListApp {
    mount: fret_data::runtime::MountedBundle,
    flushes: usize,
    events: usize,
}
impl HostApp for VirtualListApp {
    fn flush_surface_mounts(
        &mut self,
        _: crate::SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> Result<(), fret_data::BlueprintError> {
        if !runtime.is_layout_feedback() {
            self.flushes += 1;
            let viewport = self.mount.named_node("viewport").unwrap();
            let first = (runtime.frame.tree.scroll_offset(viewport)[1] / 20.0) as usize;
            let current = self.mount.virtual_viewport_snapshot(viewport).unwrap();
            if first != current.visible().start {
                let next = row_snapshot(first, current.revision() + 1);
                self.mount.stage_virtual_adapter("rows", next).unwrap();
            }
        }
        runtime.flush([&mut self.mount])
    }

    fn on_actions(
        &mut self,
        _: crate::SurfaceId,
        _: &mut HostedSurface,
        event: Option<&InputEvent>,
        _: &mut fret_core::InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<crate::HostCommand> {
        self.events += usize::from(event.is_some());
        Vec::new()
    }
}

fn row_snapshot(first: usize, revision: u64) -> fret_data::patch::VirtualAdapterSnapshot {
    use fret_data::{
        ValueKey,
        patch::{VirtualAdapterSnapshot, VirtualRowSize},
    };
    VirtualAdapterSnapshot::new(
        1,
        revision,
        (0..100)
            .map(|i| (ValueKey::U64(i), (i as i64).into()))
            .collect(),
        first..first + 4,
        VirtualRowSize::Fixed(20.0),
    )
    .unwrap()
}

fn virtual_list() -> (
    HostedSurface,
    VirtualListApp,
    SurfaceFrameInput,
    fret_core::NodeId,
) {
    use fret_data::{patch::VirtualAdapters, runtime::BundleMountOptions};
    let bundle = crate::session::bundle_fixture::compile_bundle(
        r#"@fret(1)
        extern readonly rows: VirtualAdapter<Int>
        export component Main() {
            scroll_view &viewport(w: 120px, h: 80px, axis: .y) {
                for item in @virtual(rows, extent: 20px, capacity: 4, overscan: 0) {
                    frame(w: 120px, h: 20px) { text(f"{item}") }
                }
            }
        }"#,
    );
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", row_snapshot(0, 1)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), fret_data::DataStore::new());
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let viewport = mount.named_node("viewport").unwrap();
    let input = SurfaceFrameInput::new(mount.root(), ViewportMetrics::new([120.0, 80.0]), 1.0, 0.0);
    let ui = HostedSurface::new(tree, store, Default::default(), mount.root());
    let app = VirtualListApp {
        mount,
        flushes: 0,
        events: 0,
    };
    (ui, app, input, viewport)
}

#[test]
fn native_wheel_glides_reverses_and_stops_requesting_frames() {
    use crate::driver_core::NativeScroll;
    use fret_core::{
        InputDeviceId, InputOrigin, PhysicalSequenceId, ScrollPhase, ScrollSample, ScrollSourceId,
    };
    for reduced in [false, true] {
        let (mut ui, mut app, mut input, viewport) = virtual_list();
        ui.tree.set_reduced_motion(reduced);
        let mut text = TextLayoutCache::new();
        input.delta_seconds = 1.0 / 144.0;
        let mut frame = |ui: &mut HostedSurface| {
            let result = ui
                .step_with_app(SURFACE, input, &mut text, &mut app)
                .unwrap();
            redraw_after_frame(ui, RedrawPolicy::OnDemand, result)
        };
        frame(&mut ui);
        let wheel = |ui: &mut HostedSurface, delta, serial| {
            let source = ScrollSourceId {
                device: InputDeviceId(2),
                pointer: PointerId::Mouse,
                sequence: PhysicalSequenceId(serial),
            };
            let sample = ScrollSample {
                source,
                phase: ScrollPhase::Moved,
                delta: [0., delta],
                point: [50., 10.],
                time_ns: serial * 1_000_000,
            };
            let scroll = NativeScroll::new(sample, Default::default(), None);
            assert!(
                crate::session::input::dispatch_surface_input_at(
                    ui,
                    &scroll.event(),
                    InputOrigin::Real,
                    Some(scroll),
                    (Some(source.device), None),
                    std::time::Instant::now(),
                    |_| None
                )
                .consumed
            );
        };
        wheel(&mut ui, 48., 1);
        if reduced {
            assert_eq!(ui.tree.scroll_offset(viewport)[1], 48.);
            assert!(!frame(&mut ui));
            continue;
        }
        assert_eq!(ui.tree.scroll_offset(viewport)[1], 0.);
        for _ in 0..6 {
            assert!(frame(&mut ui));
        }
        let visible = ui.tree.scroll_offset(viewport)[1];
        assert!(visible > 0. && visible < 48.);
        wheel(&mut ui, -24., 2);
        assert!(frame(&mut ui));
        assert!(ui.tree.scroll_offset(viewport)[1] < visible);
        assert!((0..144).any(|_| !frame(&mut ui)));
        assert_eq!(ui.tree.scroll_offset(viewport)[1], 0.);
        assert!(!ui.tree.has_active_animations());
        assert!(!frame(&mut ui));
    }
}

#[test]
fn continuous_input_scrolls_committed_rows_until_frame_admission() {
    use crate::HostWindowId;
    use crate::session::input::surface_input;
    use fret_core::input::{PointerPhase, ScrollPhase};

    let (mut ui, mut app, input, viewport) = virtual_list();
    let mut text = TextLayoutCache::new();
    let mut clipboard = ClipboardService::default();
    ui.step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    let passes = ui.tree.layout_pass_count();
    let bounds = ui.tree.bounds(viewport).unwrap();
    let point = [bounds.x + 50.0, bounds.y + 10.0];
    app.flushes = 0;
    let moved = PointerPhase::TrackpadScroll([0.0, 20.0], Default::default(), ScrollPhase::Moved);
    for phase in [
        PointerPhase::Move([0.0; 2]),
        PointerPhase::Wheel([0.0, 20.0], Default::default()),
    ]
    .into_iter()
    .chain(std::iter::repeat_n(moved, 39))
    {
        let event = phase.at(PointerId::Mouse, point);
        ui.prepare_input_layout(SURFACE, &event, input, &mut text, &mut app)
            .unwrap();
        let mut response = surface_input(&mut ui, &event, |_| None);
        ui.settle_input_with_app(
            &mut app,
            &mut clipboard,
            (HostWindowId::PRIMARY, SURFACE),
            Some(&event),
            &mut response,
            &mut text,
        );
    }
    assert_eq!(app.events, 41);
    assert_eq!(app.flushes, 0);
    assert_eq!(ui.tree.scroll_offset(viewport), [0.0, 800.0]);
    assert_eq!(ui.tree.layout_pass_count(), passes);
    ui.step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(app.flushes, 1);
}

#[test]
fn independent_scroll_hits_the_new_virtual_row_before_frame_admission() {
    use crate::session::input::surface_input;
    use fret_core::input::{PointerPhase, ScrollPhase};

    for independent in [
        PointerPhase::Wheel([0.0, 1.0], Default::default()),
        PointerPhase::TrackpadScroll([0.0, 1.0], Default::default(), ScrollPhase::Started),
    ] {
        let (mut ui, mut app, input, viewport) = virtual_list();
        let mut text = TextLayoutCache::new();
        ui.step_with_app(SURFACE, input, &mut text, &mut app)
            .unwrap();
        app.flushes = 0;
        let point = [50.0, 10.0];
        let moved =
            PointerPhase::TrackpadScroll([0.0, 20.0], Default::default(), ScrollPhase::Moved)
                .at(PointerId::Mouse, point);
        for _ in 0..40 {
            ui.prepare_input_layout(SURFACE, &moved, input, &mut text, &mut app)
                .unwrap();
            surface_input(&mut ui, &moved, |_| None);
        }
        assert_eq!(ui.tree.scroll_offset(viewport), [0.0, 800.0]);
        let row = |ui: &HostedSurface, app: &VirtualListApp| {
            let mut result = None;
            app.mount
                .visit_virtual_viewports(&ui.tree, |view| result = view.row_node(40));
            result
        };
        assert_eq!(app.flushes, 0);
        assert_eq!(row(&ui, &app), None);
        let event = independent.at(PointerId::Mouse, point);
        ui.prepare_input_layout(SURFACE, &event, input, &mut text, &mut app)
            .unwrap();
        assert_eq!(app.flushes, 1);
        let expected = row(&ui, &app).expect("row 40 must be mounted before dispatch");
        assert_eq!(
            ui.tree.hit_test(ui.root, point),
            Some(expected),
            "{event:?}, bounds {:?}",
            ui.tree.visual_bounds(expected)
        );
        ui.tree.set_event_actions(
            expected,
            &[(fret_core::EventKind::Wheel, fret_core::ActionId(17))],
        );
        let response = surface_input(&mut ui, &event, |_| None);
        assert_eq!(response.target, Some(expected), "{event:?}");
        assert!(ui.tree.drain_actions().any(|action| matches!(
            action,
            fret_core::UiAction::Trigger {
                action: fret_core::ActionId(17),
                ..
            }
        )));
    }
}

#[test]
fn in_place_keyed_updates_refresh_input_hits_and_post_dispatch_publication() {
    use crate::session::{ClipboardService, input::surface_input};
    use fret_core::input::{PointerPhase, ScrollPhase};
    use fret_data::runtime::BundleMountOptions;

    let bundle = crate::session::bundle_fixture::compile_bundle(
        r#"@fret(1)
        extern readonly flags: KeyedTable<Int, Bool>
        export component Main() {
            col(w: 120px, h: 80px) {
                if lookup(flags, 1) ?? false { frame &hit(w: 100px, h: 40px) }
            }
        }"#,
    );
    let (mut tree, mut store) = (UiTree::new(), fret_data::DataStore::new());
    let path = store.path("flags");
    let table = store.create_keyed_table();
    store.set_keyed_table(path, table).unwrap();
    store
        .upsert_keyed_entry(table, 1i64.into(), false.into())
        .unwrap();
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
    let mut app = MountedApp(mount);
    let mut text = TextLayoutCache::new();
    let mut clipboard = ClipboardService::default();
    let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([120.0, 80.0]), 1.0, 0.0);
    for phase in [
        PointerPhase::Move([0.0; 2]),
        PointerPhase::Wheel([0.0, 1.0], Default::default()),
        PointerPhase::TrackpadScroll([0.0, 1.0], Default::default(), ScrollPhase::Moved),
    ] {
        ui.step_with_app(SURFACE, input, &mut text, &mut app)
            .unwrap();
        let event = phase.at(PointerId::Mouse, [10.0; 2]);
        assert!(ui.can_defer_input_flush(SURFACE, &event, &app));
        assert!(!input.needs_layout(&ui.tree, &mut text));
        let revision = ui.store.value_revision();
        let epoch = ui.store.keyed_table_epoch();
        ui.store
            .upsert_keyed_entry(table, 1i64.into(), true.into())
            .unwrap();
        assert_eq!(ui.store.value_revision(), revision);
        assert_ne!(ui.store.keyed_table_epoch(), epoch);
        ui.prepare_input_layout(SURFACE, &event, input, &mut text, &mut app)
            .unwrap();
        let hit = app.0.named_node("hit").unwrap();
        let mut response = surface_input(&mut ui, &event, |_| None);
        assert_eq!(response.target, Some(hit), "{event:?}");
        ui.store
            .upsert_keyed_entry(table, 1i64.into(), false.into())
            .unwrap();
        ui.settle_input_with_app(
            &mut app,
            &mut clipboard,
            (crate::HostWindowId::PRIMARY, SURFACE),
            Some(&event),
            &mut response,
            &mut text,
        );
        assert_eq!(app.0.named_node("hit"), None);
    }
}

#[test]
fn input_refreshes_store_changes_before_hit_testing() {
    use fret_core::{PointerButton, input::PointerPhase};
    let (mut ui, mut app, input) = mount_controls(
        r#"@fret(1)
        extern readonly shown: Bool
        export component Main() {
            col(w: 120px, h: 80px) {
                if shown { frame(key: "hit", w: 100px, h: 40px) }
            }
        }"#,
    );
    let mut text = TextLayoutCache::new();
    let shown = ui.store.path("shown");
    let point = [60.0, 10.0];
    let movement = PointerPhase::Move([0.0; 2]);
    for (phase, present) in [
        (movement, false),
        (PointerPhase::Down(PointerButton::Primary), true),
        (PointerPhase::Up(PointerButton::Primary), false),
        (movement, true),
    ] {
        assert!(ui.store.set(shown, present.into()));
        let event = phase.at(PointerId::Mouse, point);
        ui.prepare_input_layout(SURFACE, &event, input, &mut text, &mut app)
            .unwrap();
        let hit = ui.tree.find_by_key(ui.root, "hit");
        assert_eq!(hit.is_some(), present);
        assert_eq!(
            ui.tree
                .hit_test(ui.root, point)
                .is_some_and(|target| Some(target) == hit),
            present
        );
    }
}

#[test]
fn pointer_input_reconciles_virtual_rows_after_programmatic_scroll() {
    use crate::session::input::surface_input;
    use fret_base::RowKey;
    use fret_core::PointerButton;

    let (mut ui, mut app, input, control) = tree_view_fixture();
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    let viewport = ui.tree.find_by_key(ui.root, "rows").unwrap();
    assert!(
        ui.controls
            .tree_view(control)
            .unwrap()
            .row_node_by_key(&RowKey::Uint(40))
            .is_none()
    );
    assert!(ui.tree.set_scroll_offset(viewport, [0.0, 800.0]));
    assert_eq!(ui.tree.scroll_offset(viewport), [0.0, 800.0]);
    let bounds = ui.tree.bounds(viewport).unwrap();
    let press = InputEvent::PointerDown {
        id: PointerId::Mouse,
        button: PointerButton::Primary,
        point: [bounds.x + 50.0, bounds.y + 10.0],
    };
    ui.prepare_input_layout(SURFACE, &press, input, &mut text, &mut app)
        .unwrap();
    let row = ui
        .controls
        .tree_view(control)
        .unwrap()
        .row_node_by_key(&RowKey::Uint(40))
        .unwrap_or_else(|| {
            panic!(
                "row 40 not mounted at offset {:?}, mounted rows: {:?}",
                ui.tree.scroll_offset(viewport),
                ui.controls
                    .tree_view(control)
                    .unwrap()
                    .mounted_rows()
                    .collect::<Vec<_>>()
            )
        });
    let hit = surface_input(&mut ui, &press, |_| None).target.unwrap();
    assert!(std::iter::successors(Some(hit), |&node| ui.tree.parent(node)).any(|node| node == row));
}

#[test]
fn relayout_preserves_the_tree_view_rename_draft() {
    use crate::session::input::surface_input;
    use fret_base::RowKey;
    use fret_core::{KeyCode, KeyStroke, SeatId, UiAction};

    let (mut ui, mut app, input, control) = tree_view_fixture();
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert!(ui.controls.rename_tree_row_by_key(
        &mut ui.tree,
        &mut ui.store,
        ui.root,
        control,
        &RowKey::Uint(0),
        SeatId::PRIMARY
    ));
    let editor = ui.tree.focused().unwrap();
    let len = ui
        .tree
        .text_edit(editor)
        .unwrap()
        .draft()
        .encode_utf16()
        .count();
    assert!(ui.tree.set_text_selection_utf16(editor, [0, len]));
    let response = surface_input(&mut ui, &InputEvent::TextCommit("Renamed".into()), |_| None);
    assert!(
        response.consumed,
        "{response:?}; {:?}",
        ui.tree.text_edit(editor)
    );
    assert_eq!(
        ui.tree.text_edit(editor).map(|edit| edit.draft()),
        Some("Renamed")
    );
    let tree = ui.tree.id();
    let resized = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([400.0, 320.0]), 1.0, 0.0);
    ui.step_with_app(SURFACE, resized, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.tree.id(), tree);
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(
        ui.tree.text_edit(editor).map(|edit| edit.draft()),
        Some("Renamed")
    );
    let confirm = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
        repeat: false,
    };
    assert!(surface_input(&mut ui, &confirm, |_| None).consumed);
    let batch = ui.store.publish_frame(&mut ui.tree, [&mut app.0]).unwrap();
    assert!(batch.into_actions().any(|action| matches!(action,
        UiAction::Trigger { action, payload: Some(payload), .. }
            if ui.store.action_interner().resolve(action) == Some("rename")
                && payload.as_object().and_then(|fields| fields.get("label")).and_then(|value| value.as_str()) == Some("Renamed")
    )));
}

#[test]
fn plain_button_space_press_stays_idle_and_an_intercepted_release_cancels_it() {
    use crate::session::input::{surface_input, surface_input_after_intercept};
    use fret_core::{InputOrigin, KeyCode, KeyStroke, PseudoState};

    let (mut ui, mut app, input) = mount_controls(
        r#"
        @fret(1)
        action pressed()

        export component Main() {
            base_button {
                on press => emit pressed()
                frame &hit(key: "hit", w: 100dp, h: 24dp) @wire(headless::Button::Trigger) as part trigger
            }
        }
    "#,
    );
    let mut text = TextLayoutCache::new();
    let hit = ui.tree.find_by_key(ui.root, "hit").unwrap();
    assert!(ui.tree.set_focus_in(ui.root, hit));
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    let down = InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    };
    let up = InputEvent::KeyUp { stroke };
    assert!(surface_input(&mut ui, &down, |_| None).consumed);
    assert!(ui.tree.pseudo_state(hit).contains(PseudoState::ACTIVE));
    let frame = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert!(!frame.motion_busy);
    assert!(ui.tree.pseudo_state(hit).contains(PseudoState::ACTIVE));

    assert!(
        surface_input_after_intercept(&mut ui, &up, InputOrigin::Real, true, |_| None).is_none()
    );
    assert!(!ui.tree.pseudo_state(hit).contains(PseudoState::ACTIVE));
    assert!(ui.store.drain_actions(&mut ui.tree).is_empty());
    assert!(surface_input(&mut ui, &down, |_| None).consumed);
    assert!(surface_input(&mut ui, &up, |_| None).consumed);
    assert_eq!(ui.store.drain_actions(&mut ui.tree).len(), 1);
}

#[test]
fn on_demand_resize_updates_a_pooled_tree_window_after_layout() {
    use fret_base::{RowKey, TreeRow};

    let (mut ui, mut app, _) = mount_controls(
        r#"@fret(1)
export component Main() {
    tree_view(key: "outline", w: 120px, h: 100vh, row_height: 20, row_template: "Entry", row_capacity: 32, row_overscan: 0) {
        scroll_view(w: 120px, h: 100vh, axis: .y) as part viewport {
            host_slot(key: "rows", w: 120px, h: .fit) @wire(headless::TreeView::Content) as part content
        }
    }
}
export component Entry() wraps headless::TreeView::Item {
    state row_key: RowKey = 0u64
    state label: String = ""
    row(w: 120px, h: 20px, item_key: row_key) as export part item: Skin<Paint> { text(label) }
}
"#,
    );
    let outline = ui.tree.find_by_key(ui.root, "outline").unwrap();
    let control = ui.controls.control(outline).unwrap();
    ui.controls
        .set_tree_view_rows_by_key(
            &mut ui.tree,
            &mut ui.store,
            control,
            (0..24).map(|index| TreeRow::new_typed(RowKey::Uint(index), format!("Entry {index}"))),
        )
        .unwrap();
    let root = ui.root;
    let mut text = TextLayoutCache::new();
    let input =
        |height| SurfaceFrameInput::new(root, ViewportMetrics::new([120.0, height]), 1.0, 0.0);
    let row = |ui: &HostedSurface, key| {
        ui.controls
            .tree_view(control)
            .unwrap()
            .row_node_by_key(&RowKey::Uint(key))
    };
    let mut step = |ui: &mut HostedSurface, height| {
        let result = ui
            .step_with_app(SURFACE, input(height), &mut text, &mut app)
            .unwrap();
        (
            result.repainted,
            redraw_after_frame(ui, RedrawPolicy::OnDemand, result),
        )
    };

    step(&mut ui, 40.0);
    assert_eq!(step(&mut ui, 40.0), (false, false));
    let first = row(&ui, 0).unwrap();
    assert!(row(&ui, 4).is_none());
    assert_eq!(step(&mut ui, 120.0), (true, false));
    assert_eq!(row(&ui, 0), Some(first));
    let newly_visible = row(&ui, 4).unwrap();
    assert_eq!(step(&mut ui, 120.0), (false, false));
    assert_eq!(row(&ui, 4), Some(newly_visible));
}

#[test]
fn hosted_cursor_uses_application_coordinates_after_synthetic_hover() {
    let (mut ui, mut app, input) = external_widget();
    let mut text = TextLayoutCache::new();
    let _ = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    let _ = ui.tree.dispatch(
        ui.root,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [65.0, 10.0],
            delta: [0.0, 0.0],
        },
        Default::default(),
    );
    assert_eq!(ui.cursor_with_app(SURFACE, &app), CursorIcon::Grab);
    ui.tree
        .node_mut(ui.root)
        .unwrap()
        .set_transform(fret_core::Transform2d {
            translate: [40.0, 0.0],
            ..Default::default()
        })
        .unwrap();
    let _ = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.cursor_with_app(SURFACE, &app), CursorIcon::Crosshair);
}

#[test]
fn property_row_aligns_a_mixed_font_label_and_numeric_editor() {
    use fret_base::BaseRuntime;
    use fret_core::{layout::LayoutPass, paint::PaintCache};
    use fret_data::{DataStore, UiValue, parse_blueprint};

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = BaseRuntime::default()
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"
    @fret(1)

    export component PropertyRow() {
        row {
            text &label("Samples", key: "label")
            text_input &field(key: "field", value: "16")
        }
    }
    "#,
            )
            .unwrap(),
            "PropertyRow",
            Default::default(),
        )
        .unwrap();
    let label = tree.find_by_key(mount.root(), "label").unwrap();
    let field = tree.find_by_key(mount.root(), "field").unwrap();
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    assert!(text.register_font_bytes(font_test_data::AHEM) > 0);
    for (id, family, size) in [(label, "Noto Sans", 15), (field, "Ahem", 20)] {
        let mut node = tree.node_mut(id).unwrap();
        assert!(node.apply_property("align-self", &UiValue::Str("baseline".into())));
        assert!(node.apply_property("font-family", &UiValue::Str(family.into())));
        assert!(node.apply_property("font-size", &UiValue::I64(size)));
    }
    let mut draw = DrawList::new();
    let mut paint = PaintCache::new();
    for scale in [1.0, 1.5, 2.0] {
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([320.0, 240.0])).with_text(&mut text, scale),
        );
        let [label, number] = [label, field].map(|id| {
            fret_core::paint::extract_draw_list(&tree, id, &mut text, &mut paint, scale, &mut draw);
            draw.glyphs()[0]
        });
        assert_ne!(label.key.font_id, number.key.font_id);
        assert!(
            (label.y - number.y).abs() < 0.001,
            "{label:?} vs {number:?}"
        );
    }
}
