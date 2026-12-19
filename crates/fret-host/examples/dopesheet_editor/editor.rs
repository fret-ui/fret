use dockspace::{Axis, DockLayout, DockNode, ItemKeyMap};
use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
use fret_core::{
    DirtyFlags, InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, OccupantId, UiAction, UiTree,
    UiValue,
    behaviors::KeepLifecycle,
    input::{CaptureRequest, PointerCapture},
    paint::{PaintOverlay, PaintOverlayContext},
    text::{Blob, TextLayoutCache},
};
use fret_data::{
    BlueprintError, DataStore,
    frame::SurfaceFrameInput,
    patch::{MountOptions, MountedBlueprint},
};
use fret_dopesheet::{
    DOPESHEET_TAGS, DopesheetInput, DopesheetMount, DopesheetPanes, DopesheetRenderer,
    DopesheetSession,
    dopesheet::{
        DocId, FLICKS_PER_SECOND, PlaybackIntervals, SessionId, Tick, TickRange,
        curve::{Interpolation, KeyTangent, TangentMode},
        interaction::{LoopMode, QuantizeGrid, SnapConfig, plan_quantize_keys},
        model::{
            CurveKey, CurveTrack, TimelineDoc, TrackFlags, TrackKind, TrackProperties,
            preview::KeyCollisionPolicy,
        },
        transaction::{EditDelta, EditOp},
        view::{ViewMode, Viewport2D, YAxisMode},
    },
};
use fret_host::{
    AppHost, SurfaceId,
    session::{
        ClipboardService, FrameRequests, HostApp, HostCommand, HostConfig, HostedSurface,
        RedrawPolicy, SharedGpuContext,
    },
};
use fret_render::{DrawList, Rect};
use std::sync::Arc;
#[path = "../support/package.rs"]
mod package;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const CURVES: SurfaceId = SurfaceId(2);
const GRAPH: ViewMode = ViewMode::GraphEditor {
    y_mode: YAxisMode::Raw,
};
const SECOND: i64 = FLICKS_PER_SECOND;
const WIDTH: u32 = 760;
const HEIGHT: u32 = 420;

fn document() -> Result<TimelineDoc> {
    let mut doc = TimelineDoc::new(DocId(47));
    let rig = doc.add_track(None, TrackKind::Group)?;
    doc.set_track_properties(
        rig,
        TrackProperties {
            name: "Camera rig".into(),
            ..Default::default()
        },
    )?;
    for (i, name) in [
        "Dolly", "Pan", "Tilt", "Focus", "Aperture", "Roll", "Zoom", "Exposure",
    ]
    .into_iter()
    .enumerate()
    {
        let mut curve = CurveTrack::default();
        for n in 0..7 {
            let tick = Tick((4 + n * 12 + i as i64 % 3) * SECOND / 16 + SECOND / 160);
            let value = (n as f64 * 1.3 + i as f64 * 0.7).sin() * (1.1 - i as f64 * 0.11);
            curve.insert_key(CurveKey::new(
                tick,
                value,
                KeyTangent {
                    interpolation: Interpolation::CubicBezier,
                    tangent_mode: TangentMode::Auto,
                    in_dt: -(SECOND as f64) / 4.,
                    out_dt: SECOND as f64 / 4.,
                    ..Default::default()
                },
            ))?;
        }
        let track = doc.add_track(Some(rig), TrackKind::Curve(curve))?;
        doc.set_track_properties(
            track,
            TrackProperties {
                name: name.into(),
                ..Default::default()
            },
        )?;
    }
    Ok(doc)
}

struct Pane {
    id: SessionId,
    mount: MountedBlueprint,
    publisher: DopesheetMount,
    binding: DopesheetPanes,
    target: OccupantId,
    renderer: DopesheetRenderer,
    dirty: bool,
}

struct Editor {
    session: DopesheetSession,
    panes: [Pane; 2],
    input: DopesheetInput,
    painting: usize,
    intervals: PlaybackIntervals,
    wake_peer: [bool; 2],
}

fn fonts() -> TextLayoutCache {
    let mut cache = TextLayoutCache::new();
    for bytes in [
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    ] {
        cache.register_font_blob(Blob::new(Arc::new(bytes)));
    }
    cache
}

fn build() -> Result<(Editor, [Box<HostedSurface>; 2])> {
    let tags = [CONTROL_TAGS, DOPESHEET_TAGS].concat();
    let module = package::compile(
        "pane.fret",
        &[("pane.fret", include_str!("pane.fret"))],
        &[
            ("studio", "fret-ui-studio"),
            ("icons", "fret-ui-icons"),
            ("app", "fret-ui-app"),
        ],
        &tags,
    )?
    .compile(&tags)?;
    let viewport = Viewport2D {
        canvas_px: (570., 340.),
        ..Default::default()
    };
    let mut session = DopesheetSession::multi_view(document()?, viewport)?;
    let left = session.active_pane();
    let right = session.add_pane(Viewport2D {
        mode: GRAPH,
        ..viewport
    })?;
    session.set_playhead(Tick(SECOND * 5 / 4));
    session.rebuild_all_panes()?;
    let mut create = |id| -> Result<_> {
        session.activate_pane(id)?;
        let mut store = DataStore::new();
        let mut publisher = DopesheetMount::new(&mut store, "ds");
        publisher.try_publish(&session, &mut store)?;
        let snap = store.path("ds.snap");
        let _ = store.set(snap, session.view().snap_config.enabled_time.into());
        let mut tree = UiTree::new();
        let mount = module.mount(
            &mut tree,
            &mut store,
            "Pane",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )?;
        let root = mount.root();
        let mut controls = BaseRuntime::default();
        controls.attach(&mut tree, &mut store, &mount)?;
        let binding = DopesheetPanes::bind(&tree, &mount, mount.named_node("canvas"));
        let target = binding
            .canvas(&tree)
            .ok_or("missing projected dopesheet canvas")?;
        Ok((
            Pane {
                id,
                mount,
                publisher,
                binding,
                target,
                renderer: DopesheetRenderer::default(),
                dirty: true,
            },
            Box::new(HostedSurface::new(tree, store, controls, root)),
        ))
    };
    let (a, first) = create(left)?;
    let (b, second) = create(right)?;
    session.activate_pane(left)?;
    Ok((
        Editor {
            session,
            panes: [a, b],
            input: DopesheetInput::new(),
            painting: 0,
            intervals: PlaybackIntervals::default(),
            wake_peer: [false; 2],
        },
        [first, second],
    ))
}

fn dock([left, right]: [Box<HostedSurface>; 2]) -> Result<AppHost> {
    let mut keys = ItemKeyMap::new();
    let sheet = keys.ensure_item("Dope Sheet");
    let graph = keys.ensure_item("Curves");
    let layout = DockLayout::single(DockNode::split(
        Axis::Horizontal,
        [(DockNode::tabs([sheet]), 1.), (DockNode::tabs([graph]), 1.)],
    )?);
    Ok(AppHost::new(
        HostConfig::new("Camera rig / Animation", WIDTH * 2, HEIGHT + 36),
        left,
    )
    .with_dockspace_document(layout, keys, [(sheet, SurfaceId::ROOT), (graph, CURVES)])
    .with_tab(CURVES, right, KeepLifecycle::Keep)
    .with_text_cache(Box::new(fonts())))
}

pub(super) fn run() -> Result<()> {
    let (app, views) = build()?;
    dock(views)?.run(app)?;
    Ok(())
}

fn index(id: SurfaceId) -> usize {
    usize::from(id == CURVES)
}

impl PaintOverlay for Editor {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.panes[self.painting].target.node).then_some(bounds)
    }
    fn paint(&mut self, tree: &UiTree, ctx: PaintOverlayContext, out: &mut DrawList) {
        let pane = &mut self.panes[self.painting];
        if ctx.node == pane.target.node
            && let Some(target) = pane.binding.canvas(tree)
            && let Ok(p) = self.session.pane_projection(pane.id)
        {
            pane.renderer
                .overlay(target, p.snapshot, p.doc, p.viewport)
                .paint(tree, ctx, out);
        }
    }
}

impl Editor {
    fn refresh(&mut self, i: usize) -> Result<()> {
        self.session.rebuild_all_panes()?;
        for pane in &mut self.panes {
            pane.dirty = true;
        }
        self.wake_peer[i] = true;
        Ok(())
    }

    // Only the primary surface owns the clock. Layout feedback and peer paint cannot step it.
    fn advance(&mut self, id: SurfaceId, dt: f64) -> Result<()> {
        if id != SurfaceId::ROOT {
            return Ok(());
        }
        if self.session.is_playing() {
            self.intervals = self.session.step_playback(dt)?;
            self.refresh(0)?;
        } else {
            self.intervals = PlaybackIntervals::default();
        }
        Ok(())
    }

    fn sync(&mut self, i: usize, rt: &mut UiSurfaceRuntime<'_>) -> Result<()> {
        let [first, second] = &mut self.panes;
        let (pane, peer) = if i == 0 {
            (first, second)
        } else {
            (second, first)
        };
        let tree = &mut *rt.frame.tree;
        let store = &mut *rt.frame.store;
        let s = &mut self.session;
        let captured = self.input.captured_pointer(s);
        if let Some(pointer) = captured
            && s.active_pane() == pane.id
            && tree
                .pointer_capture(pointer)
                .is_none_or(|capture| capture.target != pane.target.node)
        {
            self.input.cancel(s)?;
            s.rebuild_all_panes()?;
            self.wake_peer[i] = true;
            peer.dirty = true;
            pane.dirty = true;
        }
        if self.input.captured_pointer(s).is_none() || s.active_pane() == pane.id {
            s.activate_pane(pane.id)?;
            if let Some(rect) = tree.bounds(pane.target.node)
                && rect.width > 0.
                && rect.height > 0.
                && s.viewport().canvas_px != (rect.width, rect.height)
            {
                if let Some(pointer) = self.input.captured_pointer(s) {
                    self.input.cancel(s)?;
                    let _ = tree.release_pointer_capture(pointer, pane.target.node);
                    self.wake_peer[i] = true;
                    peer.dirty = true;
                }
                s.set_viewport_size(rect.width, rect.height)?;
                s.rebuild_all_panes()?;
                pane.dirty = true;
            }
            pane.publisher.try_publish(s, store)?;
            let snap = store.path("ds.snap");
            let _ = store.set(snap, s.view().snap_config.enabled_time.into());
        }
        if pane.dirty {
            tree.mark_dirty(pane.target.node, DirtyFlags::PAINT);
            pane.dirty = false;
        }
        Ok(())
    }

    fn route(&mut self, i: usize, ui: &mut HostedSurface, event: &InputEvent) -> Result<bool> {
        let pane = &self.panes[i];
        let Some(target) = pane.binding.canvas(&ui.tree) else {
            return Ok(false);
        };
        let s = &mut self.session;
        let captured = self.input.captured_pointer(s);
        if captured.is_some() && s.active_pane() != pane.id {
            return Ok(false);
        }
        if captured.is_none() {
            match event {
                InputEvent::KeyDown { .. } if ui.tree.focused() == Some(target.node) => {}
                InputEvent::PointerDown { point, .. }
                | InputEvent::PointerMove { point, .. }
                | InputEvent::Wheel { point, .. }
                | InputEvent::TrackpadScroll { point, .. }
                    if ui
                        .tree
                        .visual_bounds(target.node)
                        .is_some_and(|r| r.contains(point[0], point[1])) => {}
                _ => return Ok(false),
            }
            s.activate_pane(pane.id)?;
        }
        let outcome = match self.input.handle_tree_event(s, &ui.tree, target, event) {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(pointer) = captured {
                    let _ = ui.tree.release_pointer_capture(pointer, target.node);
                }
                self.refresh(i)?;
                ui.tree.request_anim_frame(ui.root);
                return Err(error.into());
            }
        };
        if outcome.capture_requested
            && let InputEvent::PointerDown { id, button, .. } = *event
        {
            let _ = ui.tree.set_focus_in(ui.root, target.node);
            if !ui
                .tree
                .capture_pointer(CaptureRequest::controller_pointer(PointerCapture {
                    id,
                    target: target.node,
                    button,
                    pointer_lock: false,
                    cancel_on_escape: true,
                }))
            {
                self.input.cancel(s)?;
            }
        }
        if outcome.capture_released
            && let Some(pointer) = captured
        {
            let _ = ui.tree.release_pointer_capture(pointer, target.node);
        }
        if let Some(seek) = outcome.playback_interval {
            self.intervals.push(seek);
        }
        if outcome.needs_redraw || outcome.consumed || outcome.capture_released {
            self.refresh(i)?;
            ui.tree.request_anim_frame(ui.root);
        }
        Ok(outcome.consumed)
    }
    fn action(
        &mut self,
        i: usize,
        ui: &HostedSurface,
        name: &str,
        payload: &UiValue,
    ) -> Result<()> {
        let pane = &self.panes[i];
        let s = &mut self.session;
        if self.input.captured_pointer(s).is_some() {
            return Ok(());
        }
        s.activate_pane(pane.id)?;
        let arg = payload.as_str().unwrap_or_default();
        match name {
            "sheet.command" => match arg {
                "play" => s.toggle_playback(),
                "stop" => {
                    s.pause();
                    self.intervals.push(s.set_playhead(Tick(0)));
                }
                "loop" => s.set_loop_mode(LoopMode::Range(TickRange::try_new(
                    Tick(0),
                    Tick(SECOND * 5),
                )?)),
                "once" => s.set_loop_mode(LoopMode::None),
                "snap" | "free" => s.set_snap_config(SnapConfig {
                    enabled_time: arg == "snap",
                    ..s.view().snap_config
                }),
                "undo" => {
                    s.undo()?;
                }
                "redo" => {
                    s.redo()?;
                }
                "quantize" => {
                    let grid = QuantizeGrid::FrameRate(s.doc().timebase().frame_rate);
                    if let Some(delta) = plan_quantize_keys(
                        s.doc(),
                        s.selection(),
                        grid,
                        KeyCollisionPolicy::Reject,
                    )?
                    .into_delta()
                    {
                        s.apply_edit(&delta, "Quantize to frames")?;
                    }
                }
                "show_all" => {
                    let ops: Vec<_> = s
                        .doc()
                        .tracks()
                        .filter_map(|(track, entry)| {
                            let mut properties = entry.properties().clone();
                            if !properties.flags.contains(TrackFlags::HIDDEN) {
                                return None;
                            }
                            properties.flags.set(TrackFlags::HIDDEN, false);
                            Some(EditOp::SetTrackProperties { track, properties })
                        })
                        .collect();
                    if !ops.is_empty() {
                        s.apply_edit(&EditDelta::new(s.doc(), ops), "Show all tracks")?;
                    }
                }
                "sheet" => s.set_view_mode(ViewMode::DopeSheet)?,
                "curve" => s.set_view_mode(GRAPH)?,
                "split" => s.set_view_mode(ViewMode::Split {
                    split_ratio: 0.5,
                    y_mode: YAxisMode::Raw,
                })?,
                "all" | "selection" => {
                    let event = InputEvent::KeyDown {
                        stroke: KeyStroke {
                            key: KeyCode::Character("f".into()),
                            physical_key: None,
                            modifiers: Modifiers {
                                shift: arg == "selection",
                                ..Default::default()
                            },
                        },
                        repeat: false,
                    };
                    self.input
                        .handle_tree_event(s, &ui.tree, pane.target, &event)?;
                }
                _ => return Ok(()),
            },
            "sheet.collapse" | "sheet.select" => {
                pane.publisher
                    .activate_header(s, arg, name == "sheet.collapse");
            }
            "sheet.lock" | "sheet.mute" | "sheet.visibility" => {
                let Some(track) = pane.publisher.track_id(arg) else {
                    return Ok(());
                };
                let Some(entry) = s.doc().track(track) else {
                    return Ok(());
                };
                let mut properties = entry.properties().clone();
                let flag = match name {
                    "sheet.lock" => TrackFlags::LOCKED,
                    "sheet.mute" => TrackFlags::MUTE,
                    _ => TrackFlags::HIDDEN,
                };
                properties.flags.set(flag, !properties.flags.contains(flag));
                let delta = EditDelta::new(
                    s.doc(),
                    vec![EditOp::SetTrackProperties { track, properties }],
                );
                s.apply_edit(&delta, "Track properties")?;
            }
            "sheet.value" | "sheet.interpolation" | "sheet.tangent" => {
                let &[(track, id)] = s.selection().keys.as_slice() else {
                    return Ok(());
                };
                let Some(entry) = s.doc().track(track) else {
                    return Ok(());
                };
                if entry.properties().flags.contains(TrackFlags::LOCKED) {
                    return Ok(());
                }
                let TrackKind::Curve(curve) = entry.kind() else {
                    return Ok(());
                };
                let Some(mut key) = curve.key(id) else {
                    return Ok(());
                };
                match name {
                    "sheet.value" => key.value = payload.as_f64().ok_or("missing scalar")?,
                    "sheet.interpolation" => {
                        key.tangent.interpolation = match arg {
                            "linear" => Interpolation::Linear,
                            "constant" => Interpolation::Constant,
                            _ => Interpolation::CubicBezier,
                        }
                    }
                    _ => {
                        key.tangent.tangent_mode = match arg {
                            "vector" => TangentMode::Vector,
                            "free" => TangentMode::Free,
                            _ => TangentMode::Auto,
                        }
                    }
                }
                let delta =
                    EditDelta::new(s.doc(), vec![EditOp::UpdateCurveKey { track, id, key }]);
                s.apply_edit(&delta, "Edit key")?;
            }
            _ => return Ok(()),
        }
        self.refresh(i)
    }
}

impl HostApp for Editor {
    fn pane_title(&self, surface: SurfaceId) -> Option<&str> {
        Some(
            match self
                .session
                .pane_projection(self.panes[index(surface)].id)
                .ok()?
                .viewport
                .mode
            {
                ViewMode::GraphEditor { .. } => "Curves",
                ViewMode::Split { .. } => "Split",
                _ => "Dope Sheet",
            },
        )
    }

    fn frame_mounts(&mut self, id: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
        std::iter::once(&mut self.panes[index(id)].mount)
    }
    fn flush_surface_mounts(
        &mut self,
        id: SurfaceId,
        rt: &mut UiSurfaceRuntime<'_>,
    ) -> std::result::Result<(), BlueprintError> {
        let i = index(id);
        self.sync(i, rt)
            .map_err(|e| BlueprintError::new(Default::default(), e.to_string()))?;
        let pane = &mut self.panes[i];
        rt.flush([&mut pane.mount])?;
        pane.binding =
            DopesheetPanes::bind(rt.frame.tree, &pane.mount, pane.mount.named_node("canvas"));
        pane.target = pane
            .binding
            .canvas(rt.frame.tree)
            .ok_or_else(|| BlueprintError::new(Default::default(), "lost animation canvas"))?;
        Ok(())
    }
    fn paint_overlay(&mut self, id: SurfaceId) -> Option<&mut dyn PaintOverlay> {
        self.painting = index(id);
        Some(self)
    }
    fn intercept_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        self.route(index(id), ui, event).unwrap_or_else(|err| {
            eprintln!("Canvas input failed: {err}");
            false
        })
    }
    fn on_actions(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        _event: Option<&InputEvent>,
        _response: &mut fret_core::InputResponse,
        _clipboard: &mut ClipboardService,
        _text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let mut redraw = false;
        for item in ui.take_published_actions() {
            if item.is_deliverable_in(&ui.tree)
                && let UiAction::Trigger {
                    action,
                    payload: Some(payload),
                    ..
                } = item.action
                && let Some(name) = ui.store.action_interner().resolve(action)
            {
                if let Err(err) = self.action(index(id), ui, name, &payload) {
                    eprintln!("{name}: {err}");
                }
                redraw = true;
            }
        }
        if redraw {
            vec![
                HostCommand::Redraw(SurfaceId::ROOT),
                HostCommand::Redraw(CURVES),
            ]
        } else {
            Vec::new()
        }
    }
    fn before_frame(
        &mut self,
        id: SurfaceId,
        _ui: &mut HostedSurface,
        _gpu: &mut SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        if let Err(err) = self.advance(id, f64::from(input.delta_seconds)) {
            self.session.pause();
            eprintln!("Playback failed: {err}");
        }
        let i = index(id);
        let redraw = if id == SurfaceId::ROOT && self.session.is_playing() {
            RedrawPolicy::Continuous
        } else {
            RedrawPolicy::OnDemand
        };
        let siblings = if std::mem::take(&mut self.wake_peer[i]) {
            vec![if i == 0 { CURVES } else { SurfaceId::ROOT }]
        } else {
            Vec::new()
        };
        FrameRequests::new(redraw, siblings)
    }
}
