use super::*;
use fret_core::{KeyCode, KeyStroke, Modifiers, PointerButton, PointerId, layout::ViewportMetrics};
#[cfg(not(feature = "backend-cpu"))]
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_host::{HostWindowId, session::SurfaceCoordinates};
use fret_render::UiSurface;
use std::{path::PathBuf, time::Instant};

struct Workspace {
    app: Editor,
    views: [Box<HostedSurface>; 2],
    text: TextLayoutCache,
    consumed: PlaybackIntervals,
}

impl Workspace {
    fn new() -> Result<Self> {
        let (app, views) = build()?;
        let mut workspace = Self {
            app,
            views,
            text: fonts(),
            consumed: PlaybackIntervals::default(),
        };
        workspace.frame(0.)?;
        workspace.frame(0.)?;
        Ok(workspace)
    }
    fn frame(&mut self, dt: f64) -> Result<()> {
        self.frame_at_size(dt, [WIDTH as f32, HEIGHT as f32], 16.)
    }
    fn frame_at_size(&mut self, dt: f64, size: [f32; 2], root_font_size: f32) -> Result<()> {
        let now = Instant::now();
        for (id, ui) in [SurfaceId::ROOT, CURVES].into_iter().zip(&mut self.views) {
            self.app.advance(id, dt)?;
            let metrics = ViewportMetrics::new(size).with_root_font_size(root_font_size);
            let input = SurfaceFrameInput::new(ui.root, metrics, 1., dt as f32).for_surface(
                UiSurface::Offscreen {
                    width: size[0],
                    height: size[1],
                    scale_factor: 1.,
                },
            );
            ui.step_with_app_at(id, input, now, &mut self.text, &mut self.app)?;
        }
        self.consumed = self.app.finish_presentation();
        Ok(())
    }
    fn value(&self, i: usize, path: &str) -> &UiValue {
        let store = &self.views[i].store;
        store.get(store.find_path(path).unwrap()).unwrap()
    }
    fn click(&mut self, key: &str) -> Result<()> {
        use fret_host::driver_core::{DriverInput, InputTarget, dispatch_input};
        let ui = &mut self.views[0];
        let node = ui.tree.find_by_key(ui.root, key).unwrap();
        let bounds = ui.tree.visual_bounds(node).unwrap();
        let point = [bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.];
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        for event in [
            InputEvent::PointerDown { id, point, button },
            InputEvent::PointerUp { id, point, button },
        ] {
            let mut response = dispatch_input(
                InputTarget::new(
                    &mut ui.tree,
                    &mut ui.store,
                    &mut ui.controls,
                    ui.root,
                    &mut Vec::new(),
                ),
                DriverInput::new(&event, fret_core::InputOrigin::Real),
                |_| None,
            );
            ui.settle_input_with_app(
                &mut self.app,
                &mut ClipboardService::default(),
                (HostWindowId::PRIMARY, SurfaceId::ROOT),
                Some(&event),
                &mut response,
                &mut self.text,
            );
        }
        self.frame(0.)
    }

    fn point(&self) -> [f32; 2] {
        let pane = &self.app.panes[0];
        let rect = self.views[0].tree.bounds(pane.target.node()).unwrap();
        let key = self
            .app
            .session
            .pane_projection(pane.id)
            .unwrap()
            .snapshot
            .dopesheet_keys[0];
        [rect.x + key.x_px, rect.y + key.row_y_px]
    }
    fn peer(&self) -> [f32; 2] {
        let s = &self.app.session;
        let first = s
            .pane_projection(self.app.panes[0].id)
            .unwrap()
            .snapshot
            .dopesheet_keys[0];
        s.pane_projection(self.app.panes[1].id)
            .unwrap()
            .snapshot
            .graph_keys
            .iter()
            .find(|key| key.track_id == first.track_id && key.key_id == first.key_id)
            .unwrap()
            .position_px
    }
    fn send(&mut self, event: InputEvent) -> Result<()> {
        self.app
            .route_and_record(0, &mut self.views[0], InputDeviceId::DEFAULT, &event)?;
        Ok(())
    }
    fn drag(&mut self, delta: f32) -> Result<[f32; 2]> {
        let mut point = self.point();
        self.send(InputEvent::PointerDown {
            id: PointerId::Mouse,
            point,
            button: PointerButton::Primary,
        })?;
        point[0] += delta;
        self.send(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point,
            delta: [delta, 0.],
        })?;
        Ok(point)
    }
    fn release(&mut self, point: [f32; 2]) -> Result<()> {
        self.send(InputEvent::PointerUp {
            id: PointerId::Mouse,
            point,
            button: PointerButton::Primary,
        })
    }
}

#[test]
fn dock_panes_bind_their_own_chrome_and_shared_document() -> Result<()> {
    let w = Workspace::new()?;
    for (i, mode) in ["dopesheet", "curve"].into_iter().enumerate() {
        let ui = &w.views[i];
        let pane = &w.app.panes[i];
        assert_eq!(w.value(i, "ds.view_mode").as_str(), Some(mode));
        assert_eq!(w.value(i, "ds.tracks").as_list().unwrap().len(), 12);
        assert_eq!(pane.binding.canvas(&ui.tree), Some(pane.target));
        let bounds = ui.tree.bounds(pane.target.node()).unwrap();
        assert!(bounds.width > 500. && bounds.height > 250., "{bounds:?}");
        assert!(ui.tree.find_by_key(ui.root, "ds_clock").is_some());
    }
    let mut host = dock(w.views, HostBackend::Auto)?.into_session()?;
    host.present_dock_layout(
        &w.app,
        SurfaceCoordinates::new([WIDTH * 2, HEIGHT + 36], 1., 1.),
    )?;
    let [left, right] = [SurfaceId::ROOT, CURVES].map(|id| {
        host.surface_node_window_rect(
            HostWindowId::PRIMARY,
            id,
            w.app.panes[index(id)].target.node(),
        )
        .unwrap()
    });
    assert!(left.x + left.width <= right.x && left.y == right.y);
    Ok(())
}

#[test]
fn live_drag_cancel_commit_and_inspector_edit_share_one_history() -> Result<()> {
    let mut w = Workspace::new()?;
    let start = w.peer();
    for cancel in [
        InputEvent::KeyDown {
            stroke: KeyStroke {
                key: KeyCode::Escape,
                physical_key: None,
                modifiers: Modifiers::default(),
            },
            repeat: false,
        },
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
    ] {
        w.drag(40.)?;
        w.frame(0.)?;
        assert!(w.peer()[0] > start[0] + 20.);
        w.send(cancel)?;
        assert_eq!(w.peer(), start);
        assert!(w.views[0].tree.pointer_capture(PointerId::Mouse).is_none());
        assert!(!w.app.session.can_undo());
    }
    let point = w.drag(40.)?;
    w.release(point)?;
    w.frame(0.)?;
    let moved = w.peer();
    assert!(moved[0] > start[0] + 20.);
    assert!(w.value(0, "ds.selected_key").as_object().is_some());
    assert_eq!(w.value(1, "ds.can_undo"), &UiValue::Bool(true));
    w.app
        .action_and_record(0, &w.views[0], "sheet.value", &UiValue::F64(0.75))?;
    let edited = w.peer();
    assert_ne!(edited[1], moved[1]);
    for (cmd, expected) in [
        ("undo", moved),
        ("undo", start),
        ("redo", moved),
        ("redo", edited),
    ] {
        w.app
            .action_and_record(1, &w.views[1], "sheet.command", &cmd.into())?;
        assert_eq!(w.peer(), expected);
    }
    Ok(())
}

#[test]
fn playback_advances_once_for_two_presentations() -> Result<()> {
    let mut w = Workspace::new()?;
    w.click("ds_play")?;
    assert!(w.app.session.is_playing());
    w.frame(0.25)?;
    assert_eq!(w.consumed.len(), 1);
    for i in 0..2 {
        assert_eq!(
            w.value(i, "ds.playhead_tick").as_i64(),
            Some(SECOND * 3 / 2)
        );
    }
    assert_eq!(
        w.value(0, "ds.playhead_readout"),
        w.value(1, "ds.playhead_readout")
    );
    Ok(())
}

#[test]
fn dual_pane_capture() -> Result<()> {
    let mut w = Workspace::new()?;
    let point = w.drag(0.)?;
    w.release(point)?;
    w.frame(0.)?;
    // With CPU host support, include the compositor's dock strips and splitter.
    #[cfg(feature = "backend-cpu")]
    let (pixels, height) = {
        let mut host = dock(w.views, HostBackend::Auto)?.into_session()?;
        let coordinates = SurfaceCoordinates::new([WIDTH * 2, HEIGHT + 36], 1., 1.);
        let image = host.capture_dock_composite(&mut w.app, coordinates)?;
        (image.rgba().to_vec(), HEIGHT + 36)
    };
    #[cfg(not(feature = "backend-cpu"))]
    let (pixels, height) = {
        let stride = WIDTH as usize * 4;
        let mut pixels = vec![0; stride * 2 * HEIGHT as usize];
        for (i, ui) in w.views.iter().enumerate() {
            let mut pane = vec![0; stride * HEIGHT as usize];
            CpuUiRenderer::new().render(
                ui.draw_list(),
                CpuTarget::new(
                    &mut pane,
                    WIDTH,
                    HEIGHT,
                    stride,
                    CpuPixelFormat::Rgba8Srgb,
                    1.,
                ),
                fret_render::DamageRegion::FULL,
                &w.text,
            )?;
            assert!(
                pane.as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[2] > 160)
                    .count()
                    > 300
            );
            for (row, src) in pixels
                .chunks_exact_mut(2 * stride)
                .zip(pane.chunks_exact(stride))
            {
                row[i * stride..(i + 1) * stride].copy_from_slice(src);
            }
        }
        (pixels, HEIGHT)
    };
    if let Some(dir) = std::env::var_os("FRET_P47_PNG_DIR") {
        std::fs::create_dir_all(&dir)?;
        let file =
            std::fs::File::create(PathBuf::from(dir).join("dopesheet-editor-dual-pane.png"))?;
        let mut encoder = png::Encoder::new(file, WIDTH * 2, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&pixels)?;
    }
    Ok(())
}

#[test]
fn losing_tree_capture_reverts_preview_and_inspector_click_edits_the_peer() -> Result<()> {
    let mut w = Workspace::new()?;
    let start = w.peer();
    w.drag(40.)?;
    assert_ne!(w.peer(), start);
    assert!(
        w.views[0]
            .tree
            .release_pointer_capture(PointerId::Mouse, w.app.panes[0].target.node())
    );
    w.frame(0.)?;
    assert_eq!(w.peer(), start);
    assert!(w.app.input.captured_pointer(&w.app.session).is_none());
    let point = w.drag(0.)?;
    w.release(point)?;
    w.frame(0.)?;
    w.click("ds_quantize")?;
    let snapped = w.peer();
    assert_ne!(snapped[0], start[0]);
    assert_eq!(
        w.value(0, "ds.selected_key").as_object().unwrap()["tick"].as_i64(),
        Some(SECOND / 4)
    );
    w.app
        .action_and_record(1, &w.views[1], "sheet.command", &"undo".into())?;
    assert_eq!(w.peer(), start);
    w.frame(0.)?;
    w.click("ds_increase")?;
    assert_ne!(w.peer()[1], start[1]);
    Ok(())
}

#[test]
fn keyboard_presets_and_retime_toggle_route_to_the_active_pane() -> Result<()> {
    let mut w = Workspace::new()?;
    w.click("ds_retime")?;
    assert_eq!(w.value(0, "ds.retime_enabled"), &UiValue::Bool(false));
    for expected in ["Blender", "Maya", "DAW", "Default", "Blender"] {
        w.click("ds_key_preset")?;
        assert_eq!(w.value(0, "ds.key_preset").as_str(), Some(expected));
        assert_eq!(w.value(1, "ds.key_preset").as_str(), Some("Default"));
    }
    let point = w.drag(0.)?;
    w.release(point)?;
    w.send(InputEvent::KeyDown {
        stroke: KeyStroke {
            key: KeyCode::Character("a".into()),
            physical_key: None,
            modifiers: Modifiers::default(),
        },
        repeat: false,
    })?;
    w.frame(0.)?;
    assert_eq!(w.value(0, "ds.can_retime"), &UiValue::Bool(true));
    let cage_visible = |w: &Workspace| {
        w.app
            .session
            .pane_projection(w.app.panes[0].id)
            .unwrap()
            .snapshot
            .retime_cage_px
            .is_some()
    };
    for enabled in [true, false] {
        w.click("ds_retime")?;
        assert_eq!(w.value(0, "ds.retime_enabled"), &UiValue::Bool(enabled));
        assert_eq!(cage_visible(&w), enabled);
        assert_eq!(w.value(1, "ds.retime_enabled"), &UiValue::Bool(false));
    }
    Ok(())
}

#[test]
fn header_identity_survives_disclosure_and_shared_visibility_changes() -> Result<()> {
    let mut w = Workspace::new()?;
    let id = |row: usize| {
        w.value(0, "ds.tracks").as_list().unwrap()[row]
            .as_object()
            .unwrap()["id"]
            .clone()
    };
    let group = id(0);
    let track = id(1);
    for count in [4, 12] {
        w.app
            .action_and_record(0, &w.views[0], "sheet.collapse", &group)?;
        w.frame(0.)?;
        assert_eq!(w.value(0, "ds.tracks").as_list().unwrap().len(), count);
        assert_eq!(w.value(1, "ds.tracks").as_list().unwrap().len(), 12);
    }
    w.app
        .action_and_record(0, &w.views[0], "sheet.select", &track)?;
    w.frame(0.)?;
    assert_eq!(w.value(0, "ds.selection_count").as_i64(), Some(1));
    w.app
        .action_and_record(0, &w.views[0], "sheet.visibility", &track)?;
    w.frame(0.)?;
    assert_eq!(w.value(1, "ds.tracks").as_list().unwrap().len(), 11);
    w.app
        .action_and_record(1, &w.views[1], "sheet.command", &"show_all".into())?;
    w.frame(0.)?;
    assert_eq!(w.value(0, "ds.tracks").as_list().unwrap().len(), 12);
    Ok(())
}

#[test]
fn rig_lock_prevents_every_dolly_inspector_edit_and_history_entry() -> Result<()> {
    let mut w = Workspace::new()?;
    let point = w.drag(0.)?;
    w.release(point)?;
    let group = w.value(0, "ds.tracks").as_list().unwrap()[0]
        .as_object()
        .unwrap()["id"]
        .clone();
    w.app
        .action_and_record(0, &w.views[0], "sheet.lock", &group)?;
    w.frame(0.)?;
    let rows = w.value(0, "ds.tracks").as_list().unwrap();
    let dolly = rows[1].as_object().unwrap();
    assert_eq!(dolly["name"].as_str(), Some("Dolly"));
    assert_eq!(dolly["locked"], UiValue::Bool(false));
    assert_eq!(dolly["effective_locked"], UiValue::Bool(true));
    let selected = w.value(0, "ds.selected_key").clone();
    assert_eq!(
        selected.as_object().unwrap()["effective_locked"],
        UiValue::Bool(true)
    );
    let head = w.app.session.doc().history_head();
    w.click("ds_increase")?;
    for (action, payload) in [
        ("sheet.value", 0.75.into()),
        ("sheet.interpolation", "linear".into()),
        ("sheet.tangent", "free".into()),
    ] {
        w.app.action_and_record(0, &w.views[0], action, &payload)?;
    }
    w.frame(0.)?;
    assert_eq!(w.value(0, "ds.selected_key"), &selected);
    assert_eq!(w.app.session.doc().history_head(), head);
    assert!(w.app.session.undo()?);
    assert!(!w.app.session.can_undo());
    Ok(())
}

#[test]
fn second_mouse_cannot_move_cancel_or_commit_the_owners_drag() -> Result<()> {
    let mut w = Workspace::new()?;
    let point = w.point();
    let start = w.peer();
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let first = InputDeviceId(11);
    let other = InputDeviceId(12);
    let seat = SeatId(2);
    let ui = &mut w.views[0];
    ui.tree.set_pointer_device_seat(first, seat);
    ui.tree.set_pointer_device_seat(other, seat);
    assert!(w.app.intercept_input_for_device(
        SurfaceId::ROOT,
        ui,
        first,
        &InputEvent::PointerDown { id, button, point }
    ));
    let token = ui
        .tree
        .controller_capture_token_for_device(first, id)
        .unwrap();
    assert_eq!(
        ui.tree.focused_for_seat(seat),
        Some(w.app.panes[0].target.node())
    );
    assert_ne!(ui.tree.focused(), ui.tree.focused_for_seat(seat));
    let point = [point[0] + 40., point[1]];
    let motion = InputEvent::PointerMove {
        id,
        point,
        delta: [40., 0.],
    };
    let release = InputEvent::PointerUp { id, button, point };
    for event in [
        &motion,
        &release,
        &InputEvent::PointerCancel { id },
        &InputEvent::PointerDown { id, point, button },
    ] {
        assert!(
            !w.app
                .intercept_input_for_device(SurfaceId::ROOT, ui, other, event)
        );
        assert_eq!(
            ui.tree.controller_capture_token_for_device(first, id),
            Some(token)
        );
    }
    assert_eq!(w.peer(), start);
    w.frame(0.)?;
    assert!(
        w.app
            .intercept_input_for_device(SurfaceId::ROOT, &mut w.views[0], first, &motion)
    );
    assert_ne!(w.peer(), start);
    assert!(
        w.app
            .intercept_input_for_device(SurfaceId::ROOT, &mut w.views[0], first, &release)
    );
    assert!(
        w.views[0]
            .tree
            .pointer_capture_for_device(first, id)
            .is_none()
    );
    assert!(w.app.session.can_undo());
    Ok(())
}

#[test]
fn shift_extends_selection_and_canvas_exit_clears_hover() -> Result<()> {
    let mut w = Workspace::new()?;
    let point = w.drag(0.)?;
    w.release(point)?;
    let pane = &w.app.panes[0];
    let bounds = w.views[0].tree.bounds(pane.target.node()).unwrap();
    let other = w
        .app
        .session
        .pane_projection(pane.id)?
        .snapshot
        .dopesheet_keys[1];
    let point = [bounds.x + other.x_px, bounds.y + other.row_y_px];
    let id = PointerId::Mouse;
    let root = w.views[0].root;
    w.views[0].tree.set_input_modifiers_for_device(
        root,
        InputDeviceId::DEFAULT,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    w.send(InputEvent::PointerDown {
        id,
        point,
        button: PointerButton::Primary,
    })?;
    w.release(point)?;
    assert_eq!(w.app.session.selection().keys.len(), 2);
    for exit in [
        InputEvent::PointerLeave { id },
        InputEvent::WindowFocus(false),
        InputEvent::PointerMove {
            id,
            point: [1., 1.],
            delta: [0., 0.],
        },
    ] {
        w.send(InputEvent::PointerMove {
            id,
            point,
            delta: [0., 0.],
        })?;
        assert!(
            w.app
                .session
                .snapshot()
                .interaction
                .hovered_indices
                .dopesheet_key
                .is_some()
        );
        w.send(exit)?;
        assert!(
            w.app
                .session
                .snapshot()
                .interaction
                .hovered_indices
                .dopesheet_key
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn curves_alone_and_reordered_dock_presentations_share_one_clock() -> Result<()> {
    let mut w = Workspace::new()?;
    w.app.session.play();
    for (frame, visible) in [
        &[CURVES][..],
        &[CURVES],
        &[CURVES, SurfaceId::ROOT],
        &[SurfaceId::ROOT, CURVES],
    ]
    .into_iter()
    .enumerate()
    {
        for &id in visible {
            let input = SurfaceFrameInput::new(
                w.views[index(id)].root,
                ViewportMetrics::new([760., 420.]),
                1.,
                0.25,
            )
            .with_frame_epoch(frame as u64 + if id == CURVES { 10 } else { 1 });
            assert_eq!(
                w.app.prepare_frame(id, input).redraw,
                RedrawPolicy::Continuous
            );
        }
        assert_eq!(w.app.finish_presentation().len(), 1);
        assert_eq!(
            w.app.session.playhead().round_tick(),
            Some(Tick(SECOND * (6 + frame as i64) / 4))
        );
    }
    Ok(())
}

#[test]
fn presentation_drains_scrub_advance_and_stop_in_order() -> Result<()> {
    use fret_dopesheet::dopesheet::eval::TraversalMode::{Advance, Seek};
    let mut w = Workspace::new()?;
    w.app.session.play();
    w.frame(0.25)?;
    assert_eq!(w.consumed[0].mode, Advance);
    let rect = w.views[0]
        .tree
        .bounds(w.app.panes[0].target.node())
        .unwrap();
    // Click in the lower ruler playhead scrub lane (below the top Work/Loop ribbon).
    let point = [rect.x + 60., rect.y + 18.];
    w.send(InputEvent::PointerDown {
        id: PointerId::Mouse,
        button: PointerButton::Primary,
        point,
    })?;
    w.release(point)?;
    w.app.session.play();
    let target = w.app.session.playhead();
    w.frame(0.125)?;
    assert_eq!(w.app.session.playhead(), target);
    let mut modes = w.consumed.iter().map(|i| i.mode).collect::<Vec<_>>();
    w.frame(0.125)?;
    modes.extend(w.consumed.iter().map(|i| i.mode));
    assert_eq!(modes, [Seek, Advance]);
    assert_eq!(w.consumed[0].start, target);
    w.app
        .action_and_record(0, &w.views[0], "sheet.command", &"stop".into())?;
    w.frame(0.125)?;
    assert_eq!(w.consumed.len(), 1);
    assert_eq!(w.consumed[0].mode, Seek);
    assert_eq!(w.app.session.playhead().round_tick(), Some(Tick(0)));
    w.frame(0.125)?;
    assert!(w.consumed.is_empty());
    Ok(())
}

#[test]
fn fps_preset_updates_both_panes_and_frame_quantization() -> Result<()> {
    let mut w = Workspace::new()?;
    let point = w.drag(0.)?;
    w.release(point)?;
    w.frame(0.)?;
    w.click("ds_fps")?;
    for i in 0..2 {
        assert_eq!(w.value(i, "ds.fps_num").as_i64(), Some(24000));
        assert_eq!(w.value(i, "ds.fps_den").as_i64(), Some(1001));
    }
    w.click("ds_quantize")?;
    let expected = FrameRate::NTSC_23_976.frame_to_tick(6, SECOND)?;
    assert_ne!(expected, Tick(SECOND / 4));
    assert_eq!(
        w.value(0, "ds.selected_key").as_object().unwrap()["tick"].as_i64(),
        Some(expected.as_i64())
    );
    Ok(())
}

#[test]
fn header_scroll_and_clip_match_engine_rows_in_every_mode() -> Result<()> {
    let mut w = Workspace::new()?;
    for (i, mode, scale) in [(0, "sheet", 16.), (0, "split", 16.), (1, "curve", 32.)] {
        w.app
            .action_and_record(i, &w.views[i], "sheet.command", &mode.into())?;
        let frame = |w: &mut Workspace| w.frame_at_size(0., [WIDTH as f32, 265.], scale);
        frame(&mut w)?;
        frame(&mut w)?;
        let header = |ui: &HostedSurface| {
            ui.tree
                .visual_bounds(ui.tree.find_by_key(ui.root, "ds_headers").unwrap())
                .unwrap()
        };
        let before = w
            .app
            .session
            .pane_projection(w.app.panes[i].id)?
            .viewport
            .scroll_y_px;
        let clip = header(&w.views[i]);
        let point = [clip.x + 15., clip.y + 8.];
        let id = PointerId::Mouse;
        let modifiers = Modifiers::default();
        for event in [
            InputEvent::Wheel {
                id,
                point,
                modifiers,
                delta: [0., 13.],
            },
            InputEvent::TrackpadScroll {
                id,
                point,
                modifiers,
                delta: [0., 7.5],
                phase: fret_core::ScrollPhase::Moved,
            },
        ] {
            assert!(
                w.app
                    .route_and_record(i, &mut w.views[i], InputDeviceId::DEFAULT, &event)?
            );
            frame(&mut w)?;
        }
        let pane = &w.app.panes[i];
        let ui = &w.views[i];
        let canvas = ui.tree.visual_bounds(pane.target.node()).unwrap();
        let sheet = w.app.session.pane_projection(pane.id)?;
        let viewport = sheet.viewport;
        let (top, bottom) = viewport
            .pane_y_ranges()
            .dopesheet
            .unwrap_or((viewport.effective_ruler_height_px(), canvas.height));
        assert_eq!(viewport.scroll_y_px, before + 20.5);
        assert!(
            (clip.y - canvas.y - top).abs() < 0.1,
            "{mode} {clip:?} {canvas:?}"
        );
        assert!(
            (clip.height - (bottom - top)).abs() < 0.1,
            "{mode} {clip:?} {canvas:?}"
        );
        let rows = &sheet.snapshot.visible_rows;
        assert!(!rows.is_empty());
        assert_eq!(rows.len(), w.value(i, "ds.tracks").as_list().unwrap().len());
        for row in rows {
            let id = row.track_id;
            let key = format!("ds_row_{}:{}", id.index(), id.generation());
            let bounds = ui
                .tree
                .bounds(ui.tree.find_by_key(ui.root, &key).unwrap())
                .unwrap();
            assert!(
                (bounds.y - canvas.y - row.row_y_px).abs() < 0.1,
                "{mode} {bounds:?} {row:?}"
            );
            assert_eq!(bounds.height, row.height_px);
        }
    }
    Ok(())
}

#[test]
fn both_panes_drop_gpu_payloads_on_fallback_and_rebind_reused_ids() -> Result<()> {
    use fret_render::{DrawCmd, MaterialId};
    let mut w = Workspace::new()?;
    let materials = CanvasMaterials::default()
        .with_segment(MaterialId(1))
        .with_curve(MaterialId(2));
    let has_gpu = |w: &Workspace| {
        w.views[1].draw_list().commands().iter().any(|cmd| {
            matches!(
                cmd,
                DrawCmd::CustomMaterial {
                    material: MaterialId(1 | 2),
                    ..
                }
            )
        })
    };
    assert!(!has_gpu(&w));
    for generation in [1, 3] {
        w.app.set_materials(Some(materials));
        w.frame(0.)?;
        assert!(has_gpu(&w));
        for pane in &w.app.panes {
            assert_eq!(pane.renderer.gpu.generation, generation);
            assert_eq!(pane.renderer.gpu.materials, materials);
        }
        w.app.set_materials(None);
        w.frame(0.)?;
        assert!(!has_gpu(&w));
        assert!(
            w.app
                .panes
                .iter()
                .all(|p| p.renderer.gpu.materials.is_empty())
        );
    }
    Ok(())
}

#[test]
fn equal_position_seek_discards_only_one_dock_delta() -> Result<()> {
    let mut w = Workspace::new()?;
    w.app.session.play();
    w.frame(0.25)?;
    let position = w.app.session.playhead();
    w.app.session.set_playhead(position);
    w.frame(0.25)?;
    assert_eq!(w.app.session.playhead(), position);
    w.frame(0.25)?;
    assert_eq!(
        w.app.session.playhead().round_tick(),
        Some(Tick(SECOND * 7 / 4))
    );
    Ok(())
}

#[test]
fn v07_scene_payloads_motion_driver_cues_toolbar_and_drag_hud() -> Result<()> {
    let mut w = Workspace::new()?;
    let snap = w.app.session.pane_projection(w.app.panes[0].id)?.snapshot;
    // 1. Richer 0.7.0 scene: RULER_PINNED markers, DiscreteTrack state bands, clip fades, key types.
    assert!(
        !snap.ruler_markers.is_empty(),
        "expected pinned ruler markers"
    );
    assert_eq!(snap.discrete_spans.len(), 3);
    assert_eq!(snap.clips.len(), 3);
    assert!(
        snap.clips
            .iter()
            .all(|c| c.fade_in.is_some() && c.fade_out.is_some())
    );
    assert!(
        snap.dopesheet_keys
            .iter()
            .any(|k| k.key_type() == KeyframeType::Extreme)
    );
    assert!(
        snap.dopesheet_keys
            .iter()
            .any(|k| k.key_type() == KeyframeType::Breakdown)
    );

    // 2. Live Rig Preview motion leases driven by DopesheetMotionDriver with 0 B steady state.
    let reticle = w.app.panes[0].mount.named_node("rig_reticle").unwrap();
    let glow = w.app.panes[0].mount.named_node("rig_glow").unwrap();
    assert!(
        w.views[0]
            .tree
            .motion_sample_leased(reticle, MotionProperty::Rotation)
    );
    assert!(
        w.views[0]
            .tree
            .motion_sample_leased(reticle, MotionProperty::ScaleX)
    );
    assert!(
        w.views[0]
            .tree
            .motion_sample_leased(glow, MotionProperty::Opacity)
    );
    let rot_before = w.views[0]
        .tree
        .motion_sample(reticle, MotionProperty::Rotation)
        .unwrap()[0];
    let allocs = allocation_counter::measure(|| {
        w.app.session.set_playhead(Tick(SECOND * 2));
        w.app.panes[0]
            .rig
            .sync(&w.app.session, &w.app.panes[0].mount, &mut w.views[0].tree)
            .unwrap();
    });
    assert_eq!(
        allocs.count_total, 0,
        "expected 0 B steady-state rig motion sync"
    );
    let rot_after = w.views[0]
        .tree
        .motion_sample(reticle, MotionProperty::Rotation)
        .unwrap()[0];
    assert_ne!(rot_before, rot_after);

    // 3. Cue dispatch via `dispatch_playback_cues` across markers & discrete state changes.
    w.app.session.set_playhead(Tick(SECOND * 14 / 10));
    w.frame(0.)?;
    w.app.session.play();
    w.frame(0.5)?;
    assert!(
        w.value(0, "ds.cue_count").as_i64().unwrap_or(0) > 0,
        "expected crossed cue count > 0"
    );
    assert!(
        !w.value(0, "ds.cue_label").as_str().unwrap_or("").is_empty(),
        "expected cue label to be projected"
    );
    w.app.session.pause();

    // 4. 0.7.0 toolbar controls: tool mode cycle, ghost curves toggle, ruler mode cycle.
    for expected in ["razor", "slip", "select"] {
        w.click("ds_tool_mode")?;
        assert_eq!(w.value(0, "ds.tool_mode").as_str(), Some(expected));
    }
    w.click("ds_ghost")?;
    assert_eq!(w.value(0, "ds.ghost_curves_visible"), &UiValue::Bool(true));
    w.click("ds_ghost")?;
    assert_eq!(w.value(0, "ds.ghost_curves_visible"), &UiValue::Bool(false));
    for expected in ["frames", "smpte", "seconds"] {
        w.click("ds_ruler_mode")?;
        assert_eq!(w.value(0, "ds.ruler_mode").as_str(), Some(expected));
    }

    // 5. Shaped text in overlay DrawList + live DragFeedbackCapsule while dragging a key.
    assert!(!w.views[0].draw_list().glyphs().is_empty());
    let point = w.drag(36.)?;
    assert!(w.app.session.drag_feedback_capsule().is_some());
    w.frame(0.)?;
    w.release(point)?;
    Ok(())
}

#[test]
fn v08_sticky_pinning_dual_ruler_autokey_time_extend_work_range_and_edit_gate() -> Result<()> {
    use fret_dopesheet::dopesheet::{
        AutoKeyChange, AutoKeyMode, AutoKeyValue, CommitPolicy, RetimePivotMode, TimeExtendSide,
        studio::{OutlinerAction, ToolbarAction},
    };

    let mut w = Workspace::new()?;
    let left_pane = w.app.panes[0].id;
    w.app.session.activate_pane(left_pane)?;

    // 1. Sticky top-row pinning via OutlinerAction & session API + dedicated DataStore paths.
    let curves: Vec<_> = w
        .app
        .session
        .doc()
        .tracks()
        .filter_map(|(id, entry)| matches!(entry.kind(), TrackKind::Curve(_)).then_some(id))
        .collect();
    let pinned_track = curves[4];
    assert!(
        w.app
            .session
            .apply_outliner_action(OutlinerAction::TogglePinRow(pinned_track))?
    );
    w.app.refresh(0)?;
    w.frame(0.)?;
    w.app.session.activate_pane(left_pane)?;
    assert!(w.app.session.is_row_pinned(pinned_track));
    assert!(
        w.value(0, "ds.pinned_rows_height_px")
            .as_f64()
            .unwrap_or(0.0)
            > 0.0
    );
    assert_eq!(w.value(0, "ds.pinned_rows").as_list().unwrap().len(), 1);
    assert!(
        w.app
            .session
            .apply_outliner_action(OutlinerAction::ClearPinnedRows)?
    );
    w.app.refresh(0)?;
    w.frame(0.)?;
    w.app.session.activate_pane(left_pane)?;
    assert_eq!(w.value(0, "ds.pinned_rows_height_px").as_f64(), Some(0.0));
    assert!(w.value(0, "ds.pinned_rows").as_list().unwrap().is_empty());

    // 2. Dual secondary ruler via ToolbarAction updates effective_ruler_height_px() & ds.ruler_height_px.
    let base_ruler = w.value(0, "ds.ruler_height_px").as_f64().unwrap();
    assert!(
        w.app
            .session
            .apply_toolbar_action(ToolbarAction::SetSecondaryRulerMode(Some(
                RulerMode::Frames
            )))?
    );
    w.app.refresh(0)?;
    w.frame(0.)?;
    w.app.session.activate_pane(left_pane)?;
    assert_eq!(
        w.value(0, "ds.secondary_ruler_mode").as_str(),
        Some("frames")
    );
    let dual_ruler = w.value(0, "ds.ruler_height_px").as_f64().unwrap();
    assert!(
        (dual_ruler - (base_ruler + f64::from(Viewport2D::SECONDARY_RULER_HEIGHT_PX))).abs() < 0.1
    );

    // 3. AutoKey + RetimePivotMode + insert_keys_at_playhead.
    w.app
        .session
        .set_auto_key_mode(AutoKeyMode::InsertOrReplace)?;
    w.app
        .session
        .set_retime_pivot_mode(RetimePivotMode::Playhead)?;
    w.app.refresh(0)?;
    w.frame(0.)?;
    w.app.session.activate_pane(left_pane)?;
    assert_eq!(
        w.value(0, "ds.auto_key_mode").as_str(),
        Some("insert_or_replace")
    );
    assert_eq!(
        w.value(0, "ds.retime_pivot_mode").as_str(),
        Some("playhead")
    );
    let target_curve = curves[0];
    let before_keys = w.app.session.doc().curve_track(target_curve)?.times().len();
    w.app.session.set_playhead(Tick(SECOND * 3 + SECOND / 7));
    assert!(w.app.session.apply_auto_key(&[AutoKeyChange {
        track: target_curve,
        value: AutoKeyValue::Scalar(0.42),
    }])?);
    assert_eq!(
        w.app.session.doc().curve_track(target_curve)?.times().len(),
        before_keys + 1
    );
    w.app.session.set_playhead(Tick(SECOND * 3 + SECOND / 5));
    assert!(w.app.session.insert_keys_at_playhead(&[target_curve])?);
    assert_eq!(
        w.app.session.doc().curve_track(target_curve)?.times().len(),
        before_keys + 2
    );

    // 4. Live TimeExtend gesture with HUD feedback & commit/undo.
    let pivot = Tick(SECOND * 2);
    assert!(
        w.app
            .session
            .begin_time_extend(TimeExtendSide::Right, pivot)?
    );
    assert!(w.app.session.update_time_extend(SECOND / 4)?);
    assert!(w.app.session.drag_feedback_capsule().is_some());
    assert!(w.app.session.commit_time_extend()?);
    assert!(w.app.session.undo()?);

    // 5. WorkRange ruler-ribbon drag inside `[0, layout.loop_bar_height_px())`.
    w.app.refresh(0)?;
    w.frame(0.)?;
    w.app.session.activate_pane(left_pane)?;
    let work_before = w.app.session.work_range().expect("work_range");
    let rect = w.views[0]
        .tree
        .bounds(w.app.panes[0].target.node())
        .unwrap();
    let (_, x1) = w
        .app
        .session
        .pane_projection(left_pane)?
        .snapshot
        .work_range_x_px
        .expect("work_range_x_px");
    let ribbon_y = w
        .app
        .session
        .pane_projection(left_pane)?
        .viewport
        .layout
        .loop_bar_height_px()
        * 0.5;
    let start_pt = [rect.x + x1, rect.y + ribbon_y];
    let end_pt = [rect.x + x1 - 40.0, rect.y + ribbon_y];
    w.send(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: start_pt,
        button: PointerButton::Primary,
    })?;
    w.send(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: end_pt,
        delta: [-40.0, 0.0],
    })?;
    w.release(end_pt)?;
    w.frame(0.)?;
    w.app.session.activate_pane(left_pane)?;
    assert_ne!(w.app.session.work_range(), Some(work_before));

    // 6. FrameEditGate prevents double-submission under CommitPolicy::External.
    w.app.session.set_commit_policy(CommitPolicy::External);
    let mut gate = w.app.session.frame_edit_gate();
    assert!(gate.can_submit());
    assert_eq!(w.value(0, "ds.can_submit_edit"), &UiValue::Bool(true));
    let first = w.app.session.try_submit_gated(&mut gate, |s| {
        s.apply_auto_key(&[AutoKeyChange {
            track: target_curve,
            value: AutoKeyValue::Scalar(0.88),
        }])
    })?;
    assert_eq!(first, Some(false));
    assert!(!gate.can_submit());
    assert!(w.app.session.pending_transaction().is_some());
    w.app.refresh(0)?;
    w.frame(0.)?;
    w.app.session.activate_pane(left_pane)?;
    assert_eq!(w.value(0, "ds.can_submit_edit"), &UiValue::Bool(false));
    let second = w.app.session.try_submit_gated(&mut gate, |s| {
        s.apply_auto_key(&[AutoKeyChange {
            track: target_curve,
            value: AutoKeyValue::Scalar(0.11),
        }])
    })?;
    assert_eq!(second, None);
    w.app.session.accept_pending()?;
    w.app.refresh(0)?;
    w.frame(0.)?;
    assert_eq!(w.value(0, "ds.can_submit_edit"), &UiValue::Bool(true));
    Ok(())
}
