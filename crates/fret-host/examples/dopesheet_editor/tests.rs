use super::*;
use fret_core::{PointerButton, PointerId, layout::ViewportMetrics};
#[cfg(not(feature = "backend-cpu"))]
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_host::{HostWindowId, session::SurfaceCoordinates};
use fret_render::UiSurface;
use std::{path::PathBuf, time::Instant};

struct Workspace {
    app: Editor,
    views: [Box<HostedSurface>; 2],
    text: TextLayoutCache,
}

impl Workspace {
    fn new() -> Result<Self> {
        let (app, views) = build()?;
        let mut workspace = Self {
            app,
            views,
            text: fonts(),
        };
        workspace.frame(0.)?;
        workspace.frame(0.)?;
        Ok(workspace)
    }
    fn frame(&mut self, dt: f64) -> Result<()> {
        let now = Instant::now();
        for (id, ui) in [SurfaceId::ROOT, CURVES].into_iter().zip(&mut self.views) {
            self.app.advance(id, dt)?;
            let size = [WIDTH as f32, HEIGHT as f32];
            let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new(size), 1., dt as f32)
                .for_surface(UiSurface::Offscreen {
                    width: size[0],
                    height: size[1],
                    scale_factor: 1.,
                });
            ui.step_with_app_at(id, input, now, &mut self.text, &mut self.app)?;
        }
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
                InputTarget {
                    tree: &mut ui.tree,
                    store: &mut ui.store,
                    controls: &mut ui.controls,
                    root: ui.root,
                    active_touches: &mut Vec::new(),
                },
                DriverInput {
                    event: &event,
                    origin: fret_core::InputOrigin::Real,
                    scroll: None,
                    pointer: (None, None),
                },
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
        let rect = self.views[0].tree.bounds(pane.target.node).unwrap();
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
        self.app.route(0, &mut self.views[0], &event)?;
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
        assert_eq!(w.value(i, "ds.tracks").as_list().unwrap().len(), 9);
        assert_eq!(pane.binding.canvas(&ui.tree), Some(pane.target));
        let bounds = ui.tree.bounds(pane.target.node).unwrap();
        assert!(bounds.width > 500. && bounds.height > 250., "{bounds:?}");
        assert!(ui.tree.find_by_key(ui.root, "ds_clock").is_some());
    }
    let mut host = dock(w.views)?.into_session()?;
    host.present_dock_layout(
        &w.app,
        SurfaceCoordinates::new([WIDTH * 2, HEIGHT + 36], 1., 1.),
    )?;
    let [left, right] = [SurfaceId::ROOT, CURVES].map(|id| {
        host.surface_node_window_rect(
            HostWindowId::PRIMARY,
            id,
            w.app.panes[index(id)].target.node,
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
        .action(0, &w.views[0], "sheet.value", &UiValue::F64(0.75))?;
    let edited = w.peer();
    assert_ne!(edited[1], moved[1]);
    for (cmd, expected) in [
        ("undo", moved),
        ("undo", start),
        ("redo", moved),
        ("redo", edited),
    ] {
        w.app.action(1, &w.views[1], "sheet.command", &cmd.into())?;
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
    assert_eq!(w.app.intervals.len(), 1);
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
        let mut host = dock(w.views)?.into_session()?;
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
                CpuTarget {
                    pixels: &mut pane,
                    width: WIDTH,
                    height: HEIGHT,
                    stride,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: 1.,
                },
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
            .release_pointer_capture(PointerId::Mouse, w.app.panes[0].target.node)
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
        .action(1, &w.views[1], "sheet.command", &"undo".into())?;
    assert_eq!(w.peer(), start);
    w.frame(0.)?;
    w.click("ds_increase")?;
    assert_ne!(w.peer()[1], start[1]);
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
    for count in [1, 9] {
        w.app.action(0, &w.views[0], "sheet.collapse", &group)?;
        w.frame(0.)?;
        assert_eq!(w.value(0, "ds.tracks").as_list().unwrap().len(), count);
        assert_eq!(w.value(1, "ds.tracks").as_list().unwrap().len(), 9);
    }
    w.app.action(0, &w.views[0], "sheet.select", &track)?;
    w.frame(0.)?;
    assert_eq!(w.value(0, "ds.selection_count").as_i64(), Some(1));
    w.app.action(0, &w.views[0], "sheet.visibility", &track)?;
    w.frame(0.)?;
    assert_eq!(w.value(1, "ds.tracks").as_list().unwrap().len(), 8);
    w.app
        .action(1, &w.views[1], "sheet.command", &"show_all".into())?;
    w.frame(0.)?;
    assert_eq!(w.value(0, "ds.tracks").as_list().unwrap().len(), 9);
    Ok(())
}
