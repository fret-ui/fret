use dockspace::{Axis, DockLayout, DockNode, ItemKeyMap};
use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_canvas::CanvasMaterials;
#[cfg(feature = "backend-wgpu")]
use fret_canvas::{
    CANVAS_CURVE_MATERIAL, CANVAS_SEGMENT_MATERIAL, CURVE_SDF_SHADER_WGSL, SEGMENT_SDF_SHADER_WGSL,
};
use fret_core::{
    DirtyFlags, InputDeviceId, InputEvent, NodeId, OccupantId, PointerId, SeatId, TransactionId,
    UiAction, UiTree, UiValue,
    behaviors::KeepLifecycle,
    input::{CaptureRequest, PointerCapture},
    paint::{PaintOverlay, PaintOverlayContext},
    text::{Blob, TextLayoutCache},
};
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_data::frame::SurfaceFrameInput;
use fret_data::{BlueprintError, DataStore, patch::MountOptions, runtime::MountedBundle};
use fret_dopesheet::{
    DOPESHEET_TAGS, DopesheetInput, DopesheetMount, DopesheetPanes, DopesheetRenderer,
    DopesheetSession,
    dopesheet::{
        DocId, FLICKS_PER_SECOND, FrameRate, KeyFieldEdit, KeyMap, PayloadId, PlaybackIntervals,
        SessionId, Tick, TickRange,
        curve::{Interpolation, KeyTangent, TangentMode},
        interaction::{
            CaptureEffect, LoopMode, QuantizeGrid, SnapConfig, TimelineCommand, plan_quantize_keys,
        },
        model::{
            CurveKey, CurveTrack, Marker, MarkerTrack, TimelineDoc, TrackFlags, TrackKind,
            TrackProperties, preview::KeyCollisionPolicy,
        },
        transaction::{CoalesceKey, EditDelta, EditOp},
        view::{RowHeightPolicy, TrackKindHeights, ViewMode, Viewport2D, YAxisMode},
    },
};
#[cfg(feature = "backend-wgpu")]
use fret_host::session::SharedGpuContext;
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_host::session::{FrameRequests, RedrawPolicy};
use fret_host::{
    AppHost, HostBackend, SurfaceId,
    session::{ClipboardService, HostApp, HostCommand, HostConfig, HostedSurface},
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
    let cues = doc.add_track(None, TrackKind::Marker(MarkerTrack::default()))?;
    doc.set_track_properties(
        cues,
        TrackProperties {
            name: "Cut cues".into(),
            ..Default::default()
        },
    )?;
    for (start, duration, label) in [(SECOND / 2, SECOND, "Reveal"), (SECOND * 4, 0, "Cut")] {
        doc.add_marker(
            cues,
            Marker::new(
                TickRange::try_new(Tick(start), Tick(duration))?,
                PayloadId(0),
                label.into(),
            ),
        )?;
    }
    Ok(doc)
}

#[derive(Clone, Copy, Default)]
enum KeyPreset {
    #[default]
    Default,
    Blender,
    Maya,
    Daw,
}

impl KeyPreset {
    fn next(self) -> Self {
        match self {
            Self::Default => Self::Blender,
            Self::Blender => Self::Maya,
            Self::Maya => Self::Daw,
            Self::Daw => Self::Default,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Blender => "Blender",
            Self::Maya => "Maya",
            Self::Daw => "DAW",
        }
    }

    fn key_map(self) -> KeyMap {
        match self {
            Self::Default => KeyMap::default(),
            Self::Blender => KeyMap::blender(),
            Self::Maya => KeyMap::maya(),
            Self::Daw => KeyMap::daw(),
        }
    }
}

struct Pane {
    id: SessionId,
    mount: MountedBundle,
    publisher: DopesheetMount,
    binding: DopesheetPanes,
    target: OccupantId,
    renderer: DopesheetRenderer,
    keys: KeyPreset,
    dirty: bool,
    hover: Option<(InputDeviceId, PointerId)>,
}

#[derive(Clone, Copy)]
struct Gesture {
    device: InputDeviceId,
    seat: SeatId,
    pointer: PointerId,
    token: TransactionId,
}

impl Gesture {
    fn owns(self, tree: &UiTree, target: NodeId) -> bool {
        tree.pointer_device_seat(self.device) == self.seat
            && tree.controller_capture_token_for_device(self.device, self.pointer)
                == Some(self.token)
            && tree
                .pointer_capture_for_device(self.device, self.pointer)
                .is_some_and(|c| c.target() == target)
    }

    fn release(self, tree: &mut UiTree, target: NodeId) {
        if self.owns(tree, target) {
            let _ = tree.release_pointer_capture_for_device(self.device, self.pointer, target);
        }
    }
}

struct Editor {
    session: DopesheetSession,
    panes: [Pane; 2],
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    gpu_attached: bool,
    input: DopesheetInput,
    painting: usize,
    intervals: PlaybackIntervals,
    gesture: Option<Gesture>,
    #[allow(dead_code)]
    frame_started: bool,
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    seek_revision: u64,
    #[allow(dead_code)]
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
        dense_curve_output: fret_dopesheet::dopesheet::DenseCurveOutput::Envelope,
        ..Default::default()
    };
    let mut session = DopesheetSession::multi_view(document()?, viewport)?;
    let left = session.active_pane();
    let heights = RowHeightPolicy::ByKind(TrackKindHeights {
        group: 28.,
        marker: 34.,
        ..TrackKindHeights::uniform(viewport.layout.row_height_px)
    });
    session.set_row_height_policy(heights, None)?;
    let right = session.add_pane(Viewport2D {
        mode: GRAPH,
        ..viewport
    })?;
    session.activate_pane(right)?;
    session.set_row_height_policy(heights, None)?;
    session.set_playhead(Tick(SECOND * 5 / 4));
    session.rebuild_all_panes()?;
    let mut create = |id| -> Result<_> {
        session.activate_pane(id)?;
        let mut store = DataStore::new();
        let mut publisher = DopesheetMount::new(&mut store, "ds");
        publisher.try_publish(&session, &mut store)?;
        publish_tools(&session, KeyPreset::Default, &mut store);
        let mut tree = UiTree::new();
        let mount = module.mount(
            &mut tree,
            &mut store,
            "Pane",
            MountOptions::default().with(|options| options.track_changes = true),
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
                keys: KeyPreset::Default,
                dirty: true,
                hover: None,
            },
            Box::new(HostedSurface::new(tree, store, controls, root)),
        ))
    };
    let (a, first) = create(left)?;
    let (b, second) = create(right)?;
    session.activate_pane(left)?;
    Ok((
        Editor {
            #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
            seek_revision: session.playhead_seek_revision(),
            session,
            panes: [a, b],
            #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
            gpu_attached: false,
            input: DopesheetInput::new(),
            painting: 0,
            intervals: PlaybackIntervals::default(),
            gesture: None,
            frame_started: false,
            wake_peer: [false; 2],
        },
        [first, second],
    ))
}

fn publish_tools(session: &DopesheetSession, keys: KeyPreset, store: &mut DataStore) {
    for (name, value) in [
        ("ds.snap", session.view().snap_config.enabled_time.into()),
        ("ds.retime", session.view().retime_cage_enabled.into()),
        (
            "ds.can_retime",
            (session.selection().keys.len() >= 2).into(),
        ),
    ] {
        let path = store.path(name);
        let _ = store.set(path, value);
    }
    let path = store.path("ds.key_preset");
    if store.get(path).and_then(UiValue::as_str) != Some(keys.label()) {
        let _ = store.set(path, keys.label().into());
    }
}

fn dock([left, right]: [Box<HostedSurface>; 2], backend: HostBackend) -> Result<AppHost> {
    let mut keys = ItemKeyMap::new();
    let sheet = keys.ensure_item("Dope Sheet");
    let graph = keys.ensure_item("Curves");
    let layout = DockLayout::single(DockNode::split(
        Axis::Horizontal,
        [(DockNode::tabs([sheet]), 1.), (DockNode::tabs([graph]), 1.)],
    )?);
    let mut config = HostConfig::new("Camera rig / Animation", WIDTH * 2, HEIGHT + 36);
    config.backend = backend;
    Ok(AppHost::new(config, left)
        .with_dockspace_document(layout, keys, [(sheet, SurfaceId::ROOT), (graph, CURVES)])
        .with_tab(CURVES, right, KeepLifecycle::Keep)
        .with_text_cache(Box::new(fonts())))
}

pub(super) fn run(backend: HostBackend) -> Result<()> {
    let (app, views) = build()?;
    dock(views, backend)?.run(app)?;
    Ok(())
}

fn index(id: SurfaceId) -> usize {
    usize::from(id == CURVES)
}

impl PaintOverlay for Editor {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.panes[self.painting].target.node()).then_some(bounds)
    }
    fn paint(&mut self, tree: &UiTree, ctx: PaintOverlayContext, out: &mut DrawList) {
        let pane = &mut self.panes[self.painting];
        if ctx.node == pane.target.node()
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

    // Surface epochs diverge while a tab is hidden. A dock presentation delimits
    // one shared frame, regardless of which visible pane is visited first.
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn advance(&mut self, id: SurfaceId, dt: f64) -> Result<()> {
        if std::mem::replace(&mut self.frame_started, true) {
            return Ok(());
        }
        // A seek between presentations invalidates the elapsed time before it.
        let revision = self.session.playhead_seek_revision();
        let seeked = std::mem::replace(&mut self.seek_revision, revision) != revision;
        if !seeked && self.session.is_playing() {
            self.intervals.push(self.session.advance_playback(dt)?);
            self.refresh(index(id))?;
        }
        Ok(())
    }

    // The consumer receives every advance and seek in dispatch order, including
    // seeks queued between frames and a final rewind after playback stops.
    fn finish_presentation(&mut self) -> PlaybackIntervals {
        self.frame_started = false;
        std::mem::take(&mut self.intervals)
    }

    fn sync(&mut self, i: usize, rt: &mut UiSurfaceRuntime<'_>) -> Result<()> {
        let [first, second] = &mut self.panes;
        let (pane, peer) = if i == 0 {
            (first, second)
        } else {
            (second, first)
        };
        let (tree, store) = rt.frame.tree_store_mut();
        let s = &mut self.session;
        if let Some(owner) = self.gesture
            && s.active_pane() == pane.id
            && !owner.owns(tree, pane.target.node())
        {
            self.gesture = None;
            pane.hover = None;
            self.input.cancel(s)?;
            s.rebuild_all_panes()?;
            self.wake_peer[i] = true;
            peer.dirty = true;
            pane.dirty = true;
        }
        if self.input.captured_pointer(s).is_none() || s.active_pane() == pane.id {
            s.activate_pane(pane.id)?;
            if let Some(rect) = tree.bounds(pane.target.node())
                && rect.width > 0.
                && rect.height > 0.
                && s.viewport().canvas_px != (rect.width, rect.height)
            {
                if let Some(owner) = self.gesture.take() {
                    owner.release(tree, pane.target.node());
                    pane.hover = None;
                    self.input.cancel(s)?;
                    self.wake_peer[i] = true;
                    peer.dirty = true;
                }
                s.set_viewport_size(rect.width, rect.height)?;
                s.scroll_tracks(0.)?;
                s.rebuild_all_panes()?;
                pane.dirty = true;
            }
            pane.publisher.try_publish(s, store)?;
            publish_tools(s, pane.keys, store);
        }
        if pane.dirty {
            tree.mark_dirty(pane.target.node(), DirtyFlags::PAINT);
            pane.dirty = false;
        }
        Ok(())
    }

    fn route(
        &mut self,
        i: usize,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> Result<(bool, Option<fret_dopesheet::dopesheet::EvalInterval>)> {
        let pane = &mut self.panes[i];
        let Some(target) = pane.binding.canvas(&ui.tree) else {
            return Ok((false, None));
        };
        let s = &mut self.session;
        let seat = ui.tree.seat_for_input(event, device);
        let blur = matches!(event, InputEvent::WindowFocus(false));
        if let Some(owner) = self.gesture {
            if s.active_pane() != pane.id {
                return Ok((false, None));
            }
            if !owner.owns(&ui.tree, target.node()) {
                self.gesture = None;
                pane.hover = None;
                self.input.cancel(s)?;
                self.refresh(i)?;
                ui.tree.request_anim_frame(ui.root);
                return Ok((false, None));
            }
            if !blur
                && (owner.device != device
                    || owner.seat != seat
                    || event.pointer_id().is_some_and(|id| id != owner.pointer))
            {
                return Ok((false, None));
            }
        } else {
            let inside = |point: [f32; 2]| {
                ui.tree
                    .visual_bounds(target.node())
                    .is_some_and(|r| r.contains(point[0], point[1]))
            };
            match *event {
                InputEvent::KeyDown { .. }
                    if ui.tree.focused_for_seat(seat) == Some(target.node()) => {}
                InputEvent::Wheel { point, delta, .. }
                | InputEvent::TrackpadScroll { point, delta, .. }
                    if delta[1] != 0.
                        && delta[1].is_finite()
                        && delta[1].abs() >= delta[0].abs()
                        && ui
                            .tree
                            .find_by_key(ui.root, "ds_headers")
                            .and_then(|n| ui.tree.visual_bounds(n))
                            .is_some_and(|r| r.contains(point[0], point[1])) =>
                {
                    s.activate_pane(pane.id)?;
                    if !s.scroll_tracks(delta[1])? {
                        return Ok((false, None));
                    }
                    self.refresh(i)?;
                    ui.tree.request_anim_frame(ui.root);
                    return Ok((true, None));
                }
                InputEvent::Wheel { point, .. } | InputEvent::TrackpadScroll { point, .. }
                    if inside(point) => {}
                InputEvent::PointerDown { id, point, .. }
                | InputEvent::PointerMove { id, point, .. }
                    if inside(point) =>
                {
                    pane.hover = Some((device, id));
                }
                InputEvent::PointerMove { id, .. }
                | InputEvent::PointerLeave { id }
                | InputEvent::PointerCancel { id }
                    if pane.hover == Some((device, id)) =>
                {
                    pane.hover = None
                }
                InputEvent::WindowFocus(false) => pane.hover = None,
                _ => return Ok((false, None)),
            }
            s.activate_pane(pane.id)?;
        }
        let modifiers = ui.tree.input_modifiers_for_seat(ui.root, seat);
        let result = ui.tree.with_input_origin(ui.root, seat, |tree| {
            self.input
                .handle_tree_event_with_modifiers(s, tree, target, event, modifiers)
        });
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(owner) = self.gesture.take() {
                    owner.release(&mut ui.tree, target.node());
                }
                pane.hover = None;
                self.refresh(i)?;
                ui.tree.request_anim_frame(ui.root);
                return Err(error.into());
            }
        };
        match outcome.capture {
            CaptureEffect::Acquire(_) => {
                if let InputEvent::PointerDown { id, button, .. } = *event {
                    let spec =
                        PointerCapture::new(id, button, target.node()).with_cancel_on_escape(true);
                    let request = if s.view().has_active_mutation() {
                        CaptureRequest::controller_edit(spec)
                    } else {
                        CaptureRequest::controller_pointer(spec)
                    };
                    if ui.tree.capture_pointer(request.with_device(device)) {
                        if let Some(token) = ui.tree.controller_capture_token_for_device(device, id)
                        {
                            self.gesture = Some(Gesture {
                                device,
                                seat,
                                pointer: id,
                                token,
                            });
                        } else {
                            let _ = ui.tree.release_pointer_capture_for_device(
                                device,
                                id,
                                target.node(),
                            );
                        }
                    }
                }
                if self.gesture.is_none() {
                    self.input.cancel(s)?;
                    pane.hover = None;
                }
            }
            CaptureEffect::Release(_) => {
                if let Some(owner) = self.gesture.take() {
                    owner.release(&mut ui.tree, target.node());
                }
                if !matches!(event, InputEvent::PointerUp { .. }) {
                    pane.hover = None;
                }
            }
            _ => {}
        }
        if outcome.consumed && matches!(event, InputEvent::PointerDown { .. }) {
            let _ = ui.tree.set_focus_for_seat(ui.root, seat, target.node());
        }
        if let Some(cursor) = outcome.cursor {
            ui.tree.node_mut(target.node())?.set_cursor(Some(cursor))?;
        }
        if outcome.consumed || blur {
            s.break_history_coalescing();
        }
        if outcome.needs_redraw {
            self.refresh(i)?;
        }
        if outcome.needs_redraw || outcome.needs_tick {
            ui.tree.request_anim_frame(ui.root);
        }
        Ok((outcome.consumed, outcome.playback_interval))
    }
    fn action(
        &mut self,
        i: usize,
        _ui: &HostedSurface,
        name: &str,
        payload: &UiValue,
    ) -> Result<Option<fret_dopesheet::dopesheet::EvalInterval>> {
        let mut seek = None;
        let pane = &mut self.panes[i];
        let s = &mut self.session;
        if self.input.captured_pointer(s).is_some() {
            return Ok(None);
        }
        s.activate_pane(pane.id)?;
        if name != "sheet.value" {
            s.break_history_coalescing();
        }
        let arg = payload.as_str().unwrap_or_default();
        match name {
            "sheet.command" => match arg {
                "play" => s.toggle_playback(),
                "stop" => {
                    s.pause();
                    seek = Some(
                        s.seek_with_cause(Tick(0), fret_dopesheet::dopesheet::SeekCause::Stop),
                    );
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
                "fps" => {
                    let mut timebase = s.doc().timebase().clone();
                    timebase.frame_rate = match timebase.frame_rate {
                        FrameRate::FPS_24 => FrameRate::FPS_25,
                        FrameRate::FPS_25 => FrameRate::NTSC_29_97,
                        FrameRate::NTSC_29_97 => FrameRate::FPS_30,
                        FrameRate::FPS_30 => FrameRate::FPS_60,
                        FrameRate::FPS_60 => FrameRate::NTSC_23_976,
                        _ => FrameRate::FPS_24,
                    };
                    s.apply_edit(
                        &EditDelta::new(s.doc(), vec![EditOp::SetTimebase { timebase }]),
                        "Change frame rate",
                    )?;
                }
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
                "retime_on" | "retime_off" => {
                    s.set_retime_cage_enabled(arg == "retime_on")?;
                }
                "key_preset" => {
                    let next = pane.keys.next();
                    s.set_key_map(next.key_map())?;
                    pane.keys = next;
                }
                "all" | "selection" => {
                    s.execute_command(if arg == "all" {
                        TimelineCommand::FrameAll
                    } else {
                        TimelineCommand::FrameSelection
                    })?;
                }
                _ => return Ok(None),
            },
            "sheet.collapse" | "sheet.select" => {
                pane.publisher
                    .activate_header(s, arg, name == "sheet.collapse");
            }
            "sheet.lock" | "sheet.mute" | "sheet.visibility" => {
                let Some(track) = pane.publisher.track_id_for(s, arg) else {
                    return Ok(None);
                };
                let Some(entry) = s.doc().track(track) else {
                    return Ok(None);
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
                    return Ok(None);
                };
                let Some(entry) = s.doc().track(track) else {
                    return Ok(None);
                };
                if s.doc().ensure_track_editable(track).is_err() {
                    return Ok(None);
                }
                let TrackKind::Curve(_) = entry.kind() else {
                    return Ok(None);
                };
                let (field, group) = match name {
                    "sheet.value" => (
                        KeyFieldEdit::Value(payload.as_f64().ok_or("missing scalar")?),
                        Some(CoalesceKey::from_parts(track.index(), id.index())),
                    ),
                    "sheet.interpolation" => (
                        KeyFieldEdit::Interpolation(match arg {
                            "linear" => Interpolation::Linear,
                            "constant" => Interpolation::Constant,
                            _ => Interpolation::CubicBezier,
                        }),
                        None,
                    ),
                    _ => (
                        KeyFieldEdit::TangentMode(match arg {
                            "vector" => TangentMode::Vector,
                            "free" => TangentMode::Free,
                            _ => TangentMode::Auto,
                        }),
                        None,
                    ),
                };
                s.apply_key_field_edit(track, id, field, group)?;
            }
            _ => return Ok(None),
        }
        if matches!(arg, "sheet" | "curve" | "split" | "undo" | "redo")
            || name == "sheet.visibility"
        {
            s.scroll_tracks(0.)?;
        }
        self.refresh(i)?;
        Ok(seek)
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

    fn frame_mounts(&mut self, id: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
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
        pane.binding = DopesheetPanes::bind(
            rt.frame.tree_mut(),
            &pane.mount,
            pane.mount.named_node("canvas"),
        );
        pane.target = pane
            .binding
            .canvas(rt.frame.tree_mut())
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
        self.intercept_input_for_device(id, ui, InputDeviceId::DEFAULT, event)
    }
    fn intercept_input_for_device(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> bool {
        self.route_and_record(index(id), ui, device, event)
            .unwrap_or_else(|err| {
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
                if let Err(err) = self.action_and_record(index(id), ui, name, &payload) {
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
    #[cfg(feature = "backend-wgpu")]
    fn on_gpu_recovered(&mut self, _: &mut SharedGpuContext) {
        self.set_materials(None);
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        id: SurfaceId,
        _ui: &mut HostedSurface,
        gpu: &mut SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        if !self.gpu_attached {
            let mut materials = CanvasMaterials::default();
            materials.segment = fret_wgpu::register_quad_material(
                &gpu.device,
                &mut gpu.renderer,
                CANVAS_SEGMENT_MATERIAL,
                SEGMENT_SDF_SHADER_WGSL,
            );
            materials.curve = fret_wgpu::register_quad_material(
                &gpu.device,
                &mut gpu.renderer,
                CANVAS_CURVE_MATERIAL,
                CURVE_SDF_SHADER_WGSL,
            );
            self.set_materials(Some(materials));
        }
        self.prepare_frame(id, input)
    }

    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        id: SurfaceId,
        _ui: &mut HostedSurface,
        _cpu: &mut fret_host::session::SharedCpuContext,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.set_materials(None);
        self.prepare_frame(id, input)
    }

    fn dock_presented(
        &mut self,
        _window: fret_host::HostWindowId,
        _surface: &fret_host::session::SolvedSurface,
    ) {
        // A media host would evaluate this batch on its event tracks here.
        let _traversals = self.finish_presentation();
    }
}

impl Editor {
    // Media consumers need ordered traversals even when several events arrive
    // between presentations. The browser presenter consumes only the final pose.
    fn route_and_record(
        &mut self,
        i: usize,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> Result<bool> {
        let (consumed, interval) = self.route(i, ui, device, event)?;
        self.intervals.extend(interval);
        Ok(consumed)
    }

    fn action_and_record(
        &mut self,
        i: usize,
        ui: &HostedSurface,
        name: &str,
        payload: &UiValue,
    ) -> Result<()> {
        let interval = self.action(i, ui, name, payload)?;
        self.intervals.extend(interval);
        Ok(())
    }

    // Both panes share the device, but their retained lists and display scales are independent.
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn set_materials(&mut self, materials: Option<CanvasMaterials>) {
        if materials.is_none() && !self.gpu_attached {
            return;
        }
        self.gpu_attached = materials.is_some();
        for pane in &mut self.panes {
            let gpu = &mut pane.renderer.gpu;
            *gpu = gpu
                .with_materials(materials.unwrap_or_default())
                .with_generation(gpu.generation.wrapping_add(1));
            pane.dirty = true;
        }
    }

    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn prepare_frame(&mut self, id: SurfaceId, input: SurfaceFrameInput) -> FrameRequests {
        let pane = &mut self.panes[index(id)];
        if pane.renderer.gpu.scale_factor != input.scale_factor() {
            pane.renderer.gpu.scale_factor = input.scale_factor();
            pane.dirty = true;
        }
        if let Err(err) = self.advance(id, f64::from(input.delta_seconds)) {
            self.session.pause();
            eprintln!("Playback failed: {err}");
        }
        let i = index(id);
        let redraw = if self.session.needs_tick() {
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
