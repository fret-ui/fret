use dockspace::{Axis, DockLayout, DockNode, ItemKeyMap};
use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_canvas::CanvasMaterials;
#[cfg(feature = "backend-wgpu")]
use fret_canvas::{
    CANVAS_CURVE_MATERIAL, CANVAS_SEGMENT_MATERIAL, CURVE_SDF_SHADER_WGSL, SEGMENT_SDF_SHADER_WGSL,
};
use fret_canvas::{Painter2D, Stroke};
use fret_core::{
    DirtyFlags, InputDeviceId, InputEvent, NodeId, OccupantId, PointerId, SeatId, TransactionId,
    UiAction, UiTree, UiValue,
    behaviors::{KeepLifecycle, MotionProperty},
    input::{CaptureRequest, PointerCapture},
    paint::{PaintOverlay, PaintOverlayContext},
    text::{Blob, TextLayoutCache},
};
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_data::frame::SurfaceFrameInput;
use fret_data::{BlueprintError, DataStore, patch::MountOptions, runtime::MountedBundle};
use fret_dopesheet::{
    DOPESHEET_TAGS, DopesheetClipPainter, DopesheetInput, DopesheetMotionDriver, DopesheetMount,
    DopesheetPanes, DopesheetRenderer, DopesheetSession, MotionChannelBinding, MotionCueTarget,
    dispatch_playback_cues,
    dopesheet::{
        DocId, EditToolMode, EvalInterval, FLICKS_PER_SECOND, FadeCurve, FadeEnvelope, FrameRate,
        InstanceId, KeyFieldEdit, KeyMap, KeyframeType, PayloadId, PlaybackIntervals, SessionId,
        Tick, TickRange,
        curve::{Interpolation, KeyTangent, TangentMode},
        eval::{EventHit, EventHitKind, PlaybackScratch},
        interaction::{
            CaptureEffect, LoopMode, QuantizeGrid, SnapConfig, TimelineCommand, plan_quantize_keys,
        },
        model::{
            Clip, ClipFades, ClipLoopMode, ClipPlacementPolicy, ClipTrack, CurveKey, CurveTrack,
            DiscreteKind, DiscreteTrack, Marker, MarkerTrack, PayloadMeta, PayloadMetaKey,
            TimelineDoc, TrackFlags, TrackKind, TrackProperties,
            preview::{KeyCollisionPolicy, ReadView},
        },
        time::ruler::RulerMode,
        transaction::{CoalesceKey, EditDelta, EditOp},
        view::{
            RowHeightPolicy, TrackKindHeights, ViewMode, Viewport2D, VisibleClip,
            VisibleClipMediaSegment, YAxisMode,
        },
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
use fret_render::{Color, DrawList, Rect};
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
            let wave = (n as f64 * 1.3 + i as f64 * 0.7).sin();
            let value = match name {
                "Zoom" => 0.96 + 0.34 * wave,
                "Exposure" => 0.68 + 0.30 * wave,
                _ => wave * (1.1 - i as f64 * 0.11),
            };
            let key_id = curve.insert_key(CurveKey::new(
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
            if n == 1 || n == 4 {
                curve.set_key_type(key_id, KeyframeType::Extreme)?;
            } else if n == 2 || n == 5 {
                curve.set_key_type(key_id, KeyframeType::Breakdown)?;
            }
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
            flags: TrackFlags::RULER_PINNED,
            ..Default::default()
        },
    )?;
    for (idx, (start, duration, label)) in [(SECOND / 2, SECOND, "Reveal"), (SECOND * 4, 0, "Cut")]
        .into_iter()
        .enumerate()
    {
        doc.add_marker(
            cues,
            Marker::new(
                TickRange::try_new(Tick(start), Tick(duration))?,
                PayloadId(idx as u64 + 1),
                label.into(),
            ),
        )?;
    }

    let mut camera_state = DiscreteTrack::default();
    camera_state.set_kind(DiscreteKind::Enum);
    camera_state.insert_key(Tick::ZERO, PayloadId(1))?;
    camera_state.insert_key(Tick(SECOND * 16 / 10), PayloadId(2))?;
    camera_state.insert_key(Tick(SECOND * 32 / 10), PayloadId(3))?;
    let state_track = doc.add_track(None, TrackKind::Discrete(camera_state))?;
    doc.set_track_properties(
        state_track,
        TrackProperties {
            name: "Camera State".into(),
            ..Default::default()
        },
    )?;
    for (payload, label, color_token) in [
        (PayloadId(1), "Wide", 0),
        (PayloadId(2), "Close-up", 1),
        (PayloadId(3), "Tracking", 2),
    ] {
        doc.upsert_payload_meta(
            PayloadMetaKey::Track(state_track, payload),
            PayloadMeta {
                label: label.into(),
                color_token,
            },
        )?;
    }

    let cuts = doc.add_track(
        None,
        TrackKind::Clip(ClipTrack::new(ClipPlacementPolicy::AllowCrossfadeOverlap)),
    )?;
    doc.set_track_properties(
        cuts,
        TrackProperties {
            name: "Camera cuts".into(),
            ..Default::default()
        },
    )?;
    for (start, duration, fade_in_ms, fade_out_ms) in
        [(0, 20, 350, 300), (16, 20, 250, 250), (32, 18, 250, 400)]
    {
        let clip_dur = Tick(SECOND * duration / 10);
        let fade_in = Tick(SECOND * fade_in_ms / 1000);
        let fade_out = Tick(SECOND * fade_out_ms / 1000);
        let mut clip = Clip::new(
            TickRange::try_new(Tick(SECOND * start / 10), clip_dur)?,
            Tick::ZERO,
            FrameRate::FPS_24,
            PayloadId(start as u64),
        )?;
        clip.fades = ClipFades {
            incoming: Some(FadeEnvelope {
                start: Tick::ZERO,
                duration: fade_in,
                curve: FadeCurve::SmoothStep,
            }),
            outgoing: Some(FadeEnvelope {
                start: Tick(clip_dur.as_i64() - fade_out.as_i64()),
                duration: fade_out,
                curve: if start == 0 {
                    FadeCurve::Linear
                } else {
                    FadeCurve::SmoothStep
                },
            }),
        };
        if start == 16 {
            clip.available_range = Some(TickRange::try_new(Tick::ZERO, Tick(SECOND / 2))?);
            clip.loop_mode = ClipLoopMode::PingPong;
        }
        doc.add_clip(cuts, clip)?;
    }
    Ok(doc)
}

struct CutClipPainter;

impl DopesheetClipPainter for CutClipPainter {
    fn paint_clip(
        &mut self,
        painter: &mut Painter2D,
        clip: &VisibleClip,
        segments: &[VisibleClipMediaSegment],
        rect: Rect,
    ) {
        if rect.width < 4.0 || rect.height < 8.0 {
            return;
        }
        let left = rect.x;
        let right = rect.x + rect.width;
        let mid_y = rect.y + rect.height * 0.5;
        let max_amp = (rect.height * 0.34).max(2.0);
        let seed = (clip.payload.0 as f32) * 0.73 + 0.5;
        let tick_stroke = Stroke::new(1.0, Color::from_srgb8(210, 224, 245, 76));

        // Filmstrip sprocket ticks along the top and bottom clip borders.
        let clip_span = (clip.x1 - clip.x0).max(1.0);
        let uv_span = (clip.source_uv.1 - clip.source_uv.0).abs().max(0.01);
        let px_per_unit = clip_span / uv_span;
        let step_px = (px_per_unit * 0.08).clamp(8.0, 20.0);
        let first_idx = ((left - clip.x0) / step_px).floor() as i32;
        let last_idx = ((right - clip.x0) / step_px).ceil() as i32;
        for idx in first_idx..=last_idx {
            let x = clip.x0 + idx as f32 * step_px;
            if x < left + 1.0 || x > right - 1.0 {
                continue;
            }
            painter.push_polyline([[x, rect.y + 1.5], [x, rect.y + 4.0]], tick_stroke, false);
            painter.push_polyline(
                [
                    [x, rect.y + rect.height - 4.0],
                    [x, rect.y + rect.height - 1.5],
                ],
                tick_stroke,
                false,
            );
        }

        // Procedural waveform bars keyed to each media segment's source time.
        let base_color = match clip.payload.0 % 3 {
            0 => Color::from_srgb8(130, 198, 255, 168),
            1 => Color::from_srgb8(148, 226, 178, 168),
            _ => Color::from_srgb8(245, 196, 128, 168),
        };
        let rev_color = Color::from_srgb8(245, 164, 148, 184);
        let bar_step = 4.0_f32;
        let paint_span =
            |painter: &mut Painter2D, x0: f32, x1: f32, src0: f64, src1: f64, reversed: bool| {
                let a = x0.max(left + 1.0);
                let b = x1.min(right - 1.0);
                if b <= a {
                    return;
                }
                let stroke = Stroke::new(1.5, if reversed { rev_color } else { base_color });
                let span_x = (x1 - x0).max(1.0);
                let mut x = ((a - x0) / bar_step).ceil() * bar_step + x0;
                while x < b {
                    let frac = f64::from(((x - x0) / span_x).clamp(0.0, 1.0));
                    let src_sec = (src0 + (src1 - src0) * frac) / SECOND as f64;
                    let phase = src_sec as f32 * 11.5 + seed;
                    let env = (0.45
                        + 0.35 * (phase * 1.7).sin().abs()
                        + 0.20 * (phase * 4.3).cos().abs())
                    .clamp(0.18, 1.0);
                    let h = max_amp * env;
                    painter.push_polyline([[x, mid_y - h], [x, mid_y + h]], stroke, false);
                    x += bar_step;
                }
            };

        if segments.is_empty() {
            paint_span(
                painter,
                clip.x0,
                clip.x1,
                0.0,
                clip.range.duration().as_i64() as f64,
                false,
            );
        } else {
            for seg in segments {
                paint_span(
                    painter,
                    seg.x0,
                    seg.x1,
                    seg.source_start_tick.to_f64(),
                    seg.source_end_tick.to_f64(),
                    seg.reversed,
                );
            }
        }
    }
}

#[derive(Default)]
struct RigMotion {
    driver: DopesheetMotionDriver,
    scratch: PlaybackScratch,
    doc_id: Option<InstanceId>,
    reticle: Option<NodeId>,
    glow: Option<NodeId>,
}

impl RigMotion {
    fn sync(
        &mut self,
        session: &DopesheetSession,
        mount: &MountedBundle,
        tree: &mut UiTree,
    ) -> Result<()> {
        let doc = session.doc();
        let reticle = mount.named_node("rig_reticle");
        let glow = mount.named_node("rig_glow");
        if self.doc_id != Some(doc.instance_id()) || self.reticle != reticle || self.glow != glow {
            self.driver.release_all(tree);
            self.doc_id = Some(doc.instance_id());
            self.reticle = reticle;
            self.glow = glow;
            let find_curve = |name: &str| {
                doc.tracks().find_map(|(id, entry)| {
                    (matches!(entry.kind(), TrackKind::Curve(_)) && entry.properties().name == name)
                        .then_some(id)
                })
            };
            if let Some(node) = reticle {
                let mut bound = 0usize;
                for (name, property, default_value) in [
                    ("Pan", MotionProperty::TranslateX, [0.0; 4]),
                    ("Tilt", MotionProperty::TranslateY, [0.0; 4]),
                    ("Roll", MotionProperty::Rotation, [0.0; 4]),
                    ("Zoom", MotionProperty::ScaleX, [1.0, 0.0, 0.0, 0.0]),
                    ("Zoom", MotionProperty::ScaleY, [1.0, 0.0, 0.0, 0.0]),
                ] {
                    if let Some(track) = find_curve(name)
                        && self.driver.bind(
                            tree,
                            MotionChannelBinding::scalar(track, node, property)
                                .with_default_value(default_value),
                        )
                    {
                        bound += 1;
                    }
                }
                if bound == 0 {
                    let fallback = [
                        MotionProperty::Rotation,
                        MotionProperty::TranslateX,
                        MotionProperty::TranslateY,
                    ];
                    for ((track, _), property) in doc
                        .tracks()
                        .filter(|(_, entry)| matches!(entry.kind(), TrackKind::Curve(_)))
                        .zip(fallback)
                    {
                        self.driver.bind_scalar(tree, track, node, property);
                    }
                }
            }
            if let Some(node) = glow {
                if let Some(track) = find_curve("Exposure") {
                    self.driver.bind(
                        tree,
                        MotionChannelBinding::scalar(track, node, MotionProperty::Opacity)
                            .with_default_value([0.65, 0.0, 0.0, 0.0]),
                    );
                }
                if let Some(track) = find_curve("Zoom") {
                    for property in [MotionProperty::ScaleX, MotionProperty::ScaleY] {
                        self.driver.bind(
                            tree,
                            MotionChannelBinding::scalar(track, node, property)
                                .with_default_value([1.0, 0.0, 0.0, 0.0]),
                        );
                    }
                }
            }
            self.driver.compile(doc, &mut self.scratch)?;
        }
        self.driver.apply_at_view(
            doc,
            session.playhead(),
            session.view().read_view(),
            &mut self.scratch,
            tree,
        )?;
        Ok(())
    }
}

#[derive(Default)]
struct CueFeed {
    label: String,
    count: u64,
    doc_id: Option<InstanceId>,
    target_node: Option<NodeId>,
    targets: Vec<MotionCueTarget>,
    scratch: Vec<EventHit>,
}

impl CueFeed {
    #[allow(dead_code)]
    fn reset(&mut self) {
        self.label.clear();
        self.count = 0;
        self.doc_id = None;
        self.target_node = None;
        self.targets.clear();
    }

    fn dispatch(
        &mut self,
        doc: &TimelineDoc,
        intervals: &[EvalInterval],
        view: ReadView,
        node: NodeId,
        tree: &mut UiTree,
    ) -> Result<usize> {
        if intervals.is_empty() {
            return Ok(0);
        }
        if self.doc_id != Some(doc.instance_id()) || self.target_node != Some(node) {
            self.targets.clear();
            for (track, entry) in doc.tracks() {
                if matches!(entry.kind(), TrackKind::Marker(_) | TrackKind::Discrete(_)) {
                    self.targets.push(MotionCueTarget::new(track, node));
                }
            }
            self.doc_id = Some(doc.instance_id());
            self.target_node = Some(node);
        }
        if self.targets.is_empty() {
            return Ok(0);
        }
        let label = &mut self.label;
        let count = &mut self.count;
        let dispatched = dispatch_playback_cues(
            doc,
            intervals,
            view,
            &self.targets,
            &mut self.scratch,
            tree,
            |hit, _| {
                *count += 1;
                let text = match hit.kind {
                    EventHitKind::MarkerStart { marker_id, .. } => {
                        doc.marker(marker_id).map(|m| m.label.as_str())
                    }
                    EventHitKind::Discrete { payload, .. } => doc
                        .resolve_payload_meta(hit.track_id, payload)
                        .map(|meta| meta.label.as_str()),
                    EventHitKind::MarkerEnd { .. } => None,
                };
                if let Some(name) = text
                    && !name.is_empty()
                    && label.as_str() != name
                {
                    label.clear();
                    label.push_str(name);
                }
                None
            },
        )?;
        Ok(dispatched)
    }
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
    rig: RigMotion,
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
    dispatched_intervals: usize,
    cues: CueFeed,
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
        group: 24.,
        marker: 24.,
        discrete: 24.,
        clip: 28.,
        ..TrackKindHeights::uniform(21.)
    });
    session.set_row_height_policy(heights, None)?;
    session.set_work_range(Some(TickRange::try_new(
        Tick(SECOND / 2),
        Tick(SECOND * 4),
    )?))?;
    let right = session.add_pane(Viewport2D {
        mode: GRAPH,
        ..viewport
    })?;
    session.activate_pane(right)?;
    session.set_row_height_policy(heights, None)?;
    session.set_work_range(Some(TickRange::try_new(
        Tick(SECOND / 2),
        Tick(SECOND * 4),
    )?))?;
    session.set_playhead(Tick(SECOND * 5 / 4));
    session.rebuild_all_panes()?;
    let empty_cues = CueFeed::default();
    let mut create = |id| -> Result<_> {
        session.activate_pane(id)?;
        let mut store = DataStore::new();
        let mut publisher = DopesheetMount::new(&mut store, "ds");
        publisher.try_publish(&session, &mut store)?;
        publish_tools(KeyPreset::Default, &empty_cues, &mut store);
        let mut tree = UiTree::new();
        tree.set_cue_capacity(32);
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
        let mut renderer = DopesheetRenderer::default();
        renderer.set_clip_painter(Some(Box::new(CutClipPainter)));
        let mut rig = RigMotion::default();
        rig.sync(&session, &mount, &mut tree)?;
        Ok((
            Pane {
                id,
                mount,
                publisher,
                binding,
                target,
                renderer,
                rig,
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
            dispatched_intervals: 0,
            cues: CueFeed::default(),
            gesture: None,
            frame_started: false,
            wake_peer: [false; 2],
        },
        [first, second],
    ))
}

fn publish_tools(keys: KeyPreset, cues: &CueFeed, store: &mut DataStore) {
    let key_preset = store.path("ds.key_preset");
    if store.get(key_preset).and_then(UiValue::as_str) != Some(keys.label()) {
        let _ = store.set(key_preset, keys.label().into());
    }
    let cue_label = store.path("ds.cue_label");
    if store.get(cue_label).and_then(UiValue::as_str) != Some(cues.label.as_str()) {
        let _ = store.set(cue_label, cues.label.as_str().into());
    }
    let cue_count = store.path("ds.cue_count");
    let count = UiValue::I64(cues.count as i64);
    if store.get(cue_count) != Some(&count) {
        let _ = store.set(cue_count, count);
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
        .with_dock_chrome(
            Some(fret_host::session::DockChromeTheme::studio_dark()),
            Default::default(),
        )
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
            let capsule = (self.session.active_pane() == pane.id)
                .then(|| self.session.drag_feedback_capsule())
                .flatten();
            pane.renderer
                .overlay(target, p.snapshot, p.doc, p.viewport)
                .with_drag_feedback(capsule)
                .paint(tree, ctx, out);
        }
    }
    fn paint_with_text(
        &mut self,
        tree: &UiTree,
        ctx: PaintOverlayContext,
        text_cache: &mut TextLayoutCache,
        out: &mut DrawList,
    ) {
        let pane = &mut self.panes[self.painting];
        if ctx.node == pane.target.node()
            && let Some(target) = pane.binding.canvas(tree)
            && let Ok(p) = self.session.pane_projection(pane.id)
        {
            let capsule = (self.session.active_pane() == pane.id)
                .then(|| self.session.drag_feedback_capsule())
                .flatten();
            pane.renderer
                .overlay(target, p.snapshot, p.doc, p.viewport)
                .with_drag_feedback(capsule)
                .paint_with_text(tree, ctx, text_cache, out);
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
        if (!seeked || !self.session.is_playing()) && self.session.needs_tick() {
            let outcome = self.session.advance_frame_into(dt, &mut self.intervals)?;
            if outcome.needs_redraw {
                self.refresh(index(id))?;
            }
        }
        Ok(())
    }

    // The consumer receives every advance and seek in dispatch order, including
    // seeks queued between frames and a final rewind after playback stops.
    fn finish_presentation(&mut self) -> PlaybackIntervals {
        self.frame_started = false;
        self.dispatched_intervals = 0;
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
        if self.dispatched_intervals < self.intervals.len() {
            let pending = &self.intervals[self.dispatched_intervals..];
            let dispatched = self.cues.dispatch(
                s.doc(),
                pending,
                s.view().read_view(),
                pane.target.node(),
                tree,
            )?;
            self.dispatched_intervals = self.intervals.len();
            if dispatched > 0 {
                self.wake_peer[i] = true;
                peer.dirty = true;
            }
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
            publish_tools(pane.keys, &self.cues, store);
        }
        pane.rig.sync(s, &pane.mount, tree)?;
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
    ) -> Result<(bool, Option<EvalInterval>)> {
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
    ) -> Result<Option<EvalInterval>> {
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
                "tool_cycle" => {
                    let next = match s.tool_mode() {
                        EditToolMode::Select => EditToolMode::Razor,
                        EditToolMode::Razor => EditToolMode::Slip,
                        _ => EditToolMode::Select,
                    };
                    s.set_tool_mode(next)?;
                }
                "tool_select" => s.set_tool_mode(EditToolMode::Select)?,
                "tool_razor" => s.set_tool_mode(EditToolMode::Razor)?,
                "tool_slip" => s.set_tool_mode(EditToolMode::Slip)?,
                "ghost_on" => {
                    let state = s.toolbar_state();
                    if !state.has_ghost_curves {
                        let curves: Vec<_> = s
                            .doc()
                            .tracks()
                            .filter_map(|(id, entry)| {
                                matches!(entry.kind(), TrackKind::Curve(_)).then_some(id)
                            })
                            .collect();
                        s.capture_ghost_curves(&curves)?;
                    } else if !state.ghost_curves_visible {
                        s.toggle_ghost_curves()?;
                    }
                }
                "ghost_off" => {
                    if s.toolbar_state().ghost_curves_visible {
                        s.toggle_ghost_curves()?;
                    }
                }
                "ruler_cycle" => {
                    let next = match s.viewport().ruler_mode {
                        RulerMode::Seconds => RulerMode::Frames,
                        RulerMode::Frames => RulerMode::Smpte { drop_frame: false },
                        _ => RulerMode::Seconds,
                    };
                    s.set_ruler_mode(next)?;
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
        // Cues for this presentation were dispatched to the live UiTree during flush
        // via `dispatch_playback_cues`; drain the completed batch here.
        let _ = self.finish_presentation();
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
        let redraw = if self.session.repaint_hint().needs_tick() {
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
