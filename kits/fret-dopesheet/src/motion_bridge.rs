//! First-principles bridge between [`dopesheet`] curves/events and [`fret_core`] motion leases,
//! sensory cues, and `@keyframes` [`Animation`] timelines.

use crate::DopesheetError;
use dopesheet::{
    DocId, DocumentStamp, FrameRate, PayloadId, Tick, TickRange, TickReal, Timebase, TrackId,
    curve::{Interpolation, KeyTangent, TangentMode},
    eval::{
        BlendMode, CompiledCurvePlan, CurveEvalRequest, EvalInterval, EvalPolicy, EvalReadView,
        EventHit, PlaybackParams, PlaybackScratch,
    },
    model::{
        ChannelGroup, CurveKey, CurveTrack, Marker, MarkerTrack, TimelineDoc, TrackKind,
        TrackProperties, preview::ReadView,
    },
    sample_events_interval_view,
};
use fret_core::{
    ChangeSource, CueTrigger, MotionSampleLease, NodeId, SeatId, UiAction, UiTree, UiValue,
    behaviors::{Animation, Curve, KeyframeTrack, MotionProperty},
    layout::Length,
};

type Result<T> = std::result::Result<T, DopesheetError>;

/// Curve track mapping for a single leased [`MotionProperty`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MotionChannelSource {
    /// Drives a 1-component scalar property (`Opacity`, `TranslateX`, `Rotation`, etc.).
    Scalar(TrackId),
    /// Drives a 2-component property (`ShadowOffset`, etc.).
    Vec2([TrackId; 2]),
    /// Drives a 4-component premultiplied RGBA color property (`Background`, `TextColor`, etc.)
    /// from straight `[r, g, b, a]` curve tracks.
    Rgba([TrackId; 4]),
    /// Drives a raw 4-component vector property (for example custom `MaterialParam` Vec4).
    Vec4([TrackId; 4]),
}

impl MotionChannelSource {
    fn tracks(self) -> smallvec::SmallVec<[TrackId; 4]> {
        match self {
            Self::Scalar(t) => smallvec::smallvec![t],
            Self::Vec2([a, b]) => smallvec::smallvec![a, b],
            Self::Rgba([r, g, b, a]) | Self::Vec4([r, g, b, a]) => {
                smallvec::smallvec![r, g, b, a]
            }
        }
    }
}

/// Binding specification between one or more [`dopesheet`] curve tracks and a [`UiTree`] node
/// [`MotionProperty`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MotionChannelBinding {
    /// Curve track(s) supplying the channel values.
    pub source: MotionChannelSource,
    /// Target node in the [`UiTree`].
    pub node: NodeId,
    /// Target paint or transform property on `node`.
    pub property: MotionProperty,
    /// Base fallback values written into the evaluation buffer before curve blending.
    pub default_value: [f64; 4],
}

impl MotionChannelBinding {
    /// Bind a single scalar curve track to a node property.
    pub const fn scalar(track: TrackId, node: NodeId, property: MotionProperty) -> Self {
        Self {
            source: MotionChannelSource::Scalar(track),
            node,
            property,
            default_value: [0.0; 4],
        }
    }

    /// Bind 4 `[r, g, b, a]` curve tracks to a color property (automatically premultiplied).
    pub const fn rgba(tracks: [TrackId; 4], node: NodeId, property: MotionProperty) -> Self {
        Self {
            source: MotionChannelSource::Rgba(tracks),
            node,
            property,
            default_value: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Bind 2 curve tracks to a 2D vector property.
    pub const fn vec2(tracks: [TrackId; 2], node: NodeId, property: MotionProperty) -> Self {
        Self {
            source: MotionChannelSource::Vec2(tracks),
            node,
            property,
            default_value: [0.0; 4],
        }
    }

    /// Bind 4 curve tracks directly to a 4-component property without premultiplication.
    pub const fn vec4(tracks: [TrackId; 4], node: NodeId, property: MotionProperty) -> Self {
        Self {
            source: MotionChannelSource::Vec4(tracks),
            node,
            property,
            default_value: [0.0; 4],
        }
    }

    /// Override the base values used when a curve track is muted or absent.
    #[must_use]
    pub const fn with_default_value(mut self, default_value: [f64; 4]) -> Self {
        self.default_value = default_value;
        self
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveBinding {
    source: MotionChannelSource,
    lease: MotionSampleLease,
    slot_start: usize,
}

/// Zero-steady-state-allocation driver connecting [`TimelineDoc`] scalar/RGBA curve tracks to
/// [`UiTree`] [`MotionSampleLease`] channels.
///
/// Compiles a reusable [`CompiledCurvePlan`] once per [`DocumentStamp`] and reuses a single
/// [`PlaybackScratch`] and `Vec<f64>` buffer on every [`Self::apply_at`] call.
#[derive(Debug, Default)]
pub struct DopesheetMotionDriver {
    bindings: Vec<ActiveBinding>,
    requests: Vec<CurveEvalRequest>,
    base: Vec<f64>,
    out: Vec<f64>,
    plan: Option<CompiledCurvePlan>,
    compiled_stamp: Option<DocumentStamp>,
    eval_policy: EvalPolicy,
}

impl DopesheetMotionDriver {
    /// Create an empty motion driver using [`EvalPolicy::playback()`].
    pub fn new() -> Self {
        Self {
            eval_policy: EvalPolicy::playback(),
            ..Self::default()
        }
    }

    /// Override the [`EvalPolicy`] used for curve compilation.
    #[must_use]
    pub fn with_eval_policy(mut self, policy: EvalPolicy) -> Self {
        self.eval_policy = policy;
        self.plan = None;
        self
    }

    /// Number of active leased bindings currently held by this driver.
    pub fn active_count(&self) -> usize {
        self.bindings.len()
    }

    /// Acquire a [`MotionSampleLease`] on `tree` for `binding`. Returns `false` if the node is
    /// missing, exiting, frozen, or another writer already holds `binding.property`.
    pub fn bind(&mut self, tree: &mut UiTree, binding: MotionChannelBinding) -> bool {
        let Some(lease) = tree.lease_motion_sample(binding.node, binding.property) else {
            return false;
        };
        let slot_start = self.base.len();
        let tracks = binding.source.tracks();
        for (i, track) in tracks.into_iter().enumerate() {
            let slot = slot_start + i;
            self.requests.push(CurveEvalRequest {
                track,
                slot,
                weight: 1.0,
                blend: BlendMode::Override,
            });
            self.base.push(binding.default_value[i]);
            self.out.push(binding.default_value[i]);
        }
        self.bindings.push(ActiveBinding {
            source: binding.source,
            lease,
            slot_start,
        });
        self.plan = None;
        self.compiled_stamp = None;
        true
    }

    /// Convenience helper to bind a single scalar curve track to `(node, property)`.
    pub fn bind_scalar(
        &mut self,
        tree: &mut UiTree,
        track: TrackId,
        node: NodeId,
        property: MotionProperty,
    ) -> bool {
        self.bind(tree, MotionChannelBinding::scalar(track, node, property))
    }

    /// Convenience helper to bind 4 RGBA curve tracks to a color property on `node`.
    pub fn bind_rgba(
        &mut self,
        tree: &mut UiTree,
        tracks: [TrackId; 4],
        node: NodeId,
        property: MotionProperty,
    ) -> bool {
        self.bind(tree, MotionChannelBinding::rgba(tracks, node, property))
    }

    /// Compile the curve plan against `doc` and pre-size reusable scratch buffers.
    pub fn compile(&mut self, doc: &TimelineDoc, scratch: &mut PlaybackScratch) -> Result<()> {
        if self.requests.is_empty() {
            self.plan = None;
            self.compiled_stamp = Some(doc.stamp());
            return Ok(());
        }
        let plan = CompiledCurvePlan::compile_with_policy(
            doc,
            &self.requests,
            self.out.len(),
            self.eval_policy,
        )?;
        scratch.prepare(&plan.requirements())?;
        self.plan = Some(plan);
        self.compiled_stamp = Some(doc.stamp());
        Ok(())
    }

    /// Evaluate all bound curves at `tick` (committed view) and write them into `tree`'s leased
    /// motion channels. Once compiled and warmed, this performs **0 B** heap allocation.
    ///
    /// Returns the number of live leased channels updated.
    pub fn apply_at(
        &mut self,
        doc: &TimelineDoc,
        tick: TickReal,
        scratch: &mut PlaybackScratch,
        tree: &mut UiTree,
    ) -> Result<usize> {
        self.apply_at_view(doc, tick, ReadView::Committed, scratch, tree)
    }

    /// Evaluate all bound curves at `tick` through `view` (supporting live preview scrubbing) and
    /// write them into `tree`'s leased motion channels.
    pub fn apply_at_view(
        &mut self,
        doc: &TimelineDoc,
        tick: TickReal,
        view: ReadView,
        scratch: &mut PlaybackScratch,
        tree: &mut UiTree,
    ) -> Result<usize> {
        if self.bindings.is_empty() {
            return Ok(0);
        }
        if self.plan.is_none() || self.compiled_stamp != Some(doc.stamp()) {
            self.compile(doc, scratch)?;
        }
        let Some(plan) = self.plan.as_ref() else {
            return Ok(0);
        };
        let eval_view = EvalReadView::from_view(doc, view)?;
        plan.evaluate(
            doc,
            PlaybackParams::new(tick).with_view(eval_view),
            scratch,
            &self.base,
            &mut self.out,
        )?;
        let mut applied = 0;
        for binding in &self.bindings {
            let s = binding.slot_start;
            let sample = match binding.source {
                MotionChannelSource::Scalar(_) => [self.out[s] as f32, 0.0, 0.0, 0.0],
                MotionChannelSource::Vec2(_) => {
                    [self.out[s] as f32, self.out[s + 1] as f32, 0.0, 0.0]
                }
                MotionChannelSource::Rgba(_) => {
                    let r = self.out[s] as f32;
                    let g = self.out[s + 1] as f32;
                    let b = self.out[s + 2] as f32;
                    let a = (self.out[s + 3] as f32).clamp(0.0, 1.0);
                    [r * a, g * a, b * a, a]
                }
                MotionChannelSource::Vec4(_) => [
                    self.out[s] as f32,
                    self.out[s + 1] as f32,
                    self.out[s + 2] as f32,
                    self.out[s + 3] as f32,
                ],
            };
            if sample.into_iter().all(f32::is_finite)
                && tree.write_leased_motion_sample(binding.lease, Some(sample))
            {
                applied += 1;
            }
        }
        Ok(applied)
    }

    /// Release every active [`MotionSampleLease`] on `tree` and clear all bindings.
    pub fn release_all(&mut self, tree: &mut UiTree) {
        for binding in self.bindings.drain(..) {
            let _ = tree.release_motion_sample(binding.lease);
        }
        self.requests.clear();
        self.base.clear();
        self.out.clear();
        self.plan = None;
        self.compiled_stamp = None;
    }
}

/// Target node and event/marker track routed by [`dispatch_playback_cues`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MotionCueTarget {
    /// Discrete or marker track sampled across playback intervals.
    pub track: TrackId,
    /// Node receiving [`CueTrigger::AnimationMarker`] cues.
    pub node: NodeId,
    /// Provenance attached to emitted cues.
    pub source_kind: ChangeSource,
    /// Input seat attached to emitted cues.
    pub seat: SeatId,
    /// Surface-local coordinates attached to emitted cues.
    pub screen_pos: [f32; 2],
}

impl MotionCueTarget {
    /// Bind an event or marker track to a node with programmatic provenance on the primary seat.
    pub const fn new(track: TrackId, node: NodeId) -> Self {
        Self {
            track,
            node,
            source_kind: ChangeSource::Programmatic,
            seat: SeatId::PRIMARY,
            screen_pos: [0.0, 0.0],
        }
    }

    /// Attach explicit surface coordinates for spatial audio or haptic feedback.
    #[must_use]
    pub const fn with_screen_pos(mut self, screen_pos: [f32; 2]) -> Self {
        self.screen_pos = screen_pos;
        self
    }

    /// Override the seat associated with emitted cues.
    #[must_use]
    pub const fn with_seat(mut self, seat: SeatId) -> Self {
        self.seat = seat;
        self
    }

    /// Override the change source associated with emitted cues.
    #[must_use]
    pub const fn with_source_kind(mut self, source_kind: ChangeSource) -> Self {
        self.source_kind = source_kind;
        self
    }
}

/// Traverse `intervals` across every [`MotionCueTarget`], emitting [`CueTrigger::AnimationMarker`]
/// cues on `tree` and optionally queuing mapped [`UiAction`]s for each crossed discrete event or
/// marker boundary.
///
/// Accepts `&[EvalInterval]` directly (including `&PlaybackIntervals` via `Deref`).
/// Reuses `scratch` so repeated calls allocate **0 B** once warmed.
pub fn dispatch_playback_cues(
    doc: &TimelineDoc,
    intervals: &[EvalInterval],
    view: ReadView,
    targets: &[MotionCueTarget],
    scratch: &mut Vec<EventHit>,
    tree: &mut UiTree,
    mut map_action: impl FnMut(&EventHit, &MotionCueTarget) -> Option<UiAction>,
) -> Result<usize> {
    let mut dispatched = 0usize;
    for &interval in intervals {
        for target in targets {
            sample_events_interval_view(doc, target.track, interval, view, None, scratch)?;
            for hit in scratch.iter() {
                let _ = tree.emit_cue(
                    target.node,
                    CueTrigger::AnimationMarker,
                    target.source_kind,
                    target.seat,
                    target.screen_pos,
                );
                if let Some(action) = map_action(hit, target) {
                    tree.emit_action(action);
                }
                dispatched += 1;
            }
        }
    }
    Ok(dispatched)
}

fn scalar_from_ui_value(value: &UiValue) -> Option<f64> {
    match value {
        UiValue::F64(v) if v.is_finite() => Some(*v),
        UiValue::I64(v) => Some(*v as f64),
        UiValue::Length(Length::Px(px)) if px.is_finite() => Some(f64::from(*px)),
        _ => None,
    }
}

fn ui_value_for_property(property: MotionProperty, value: f64) -> UiValue {
    match property {
        MotionProperty::TranslateX
        | MotionProperty::TranslateY
        | MotionProperty::TranslateZ
        | MotionProperty::Perspective
        | MotionProperty::ShadowOffsetX
        | MotionProperty::ShadowOffsetY
        | MotionProperty::ShadowBlur
        | MotionProperty::ShadowSpread
        | MotionProperty::InsetShadowOffsetX
        | MotionProperty::InsetShadowOffsetY
        | MotionProperty::InsetShadowBlur
        | MotionProperty::InsetShadowSpread => UiValue::Length(Length::Px(value as f32)),
        _ => UiValue::F64(value),
    }
}

fn property_name(property: MotionProperty) -> &'static str {
    match property {
        MotionProperty::Background => "background",
        MotionProperty::BorderColor => "border-color",
        MotionProperty::TextColor => "color",
        MotionProperty::Tint => "tint",
        MotionProperty::Opacity => "opacity",
        MotionProperty::TranslateX => "translate-x",
        MotionProperty::TranslateY => "translate-y",
        MotionProperty::TranslateZ => "translate-z",
        MotionProperty::ScaleX => "scale-x",
        MotionProperty::ScaleY => "scale-y",
        MotionProperty::Rotation => "rotation",
        MotionProperty::SkewX => "skew-x",
        MotionProperty::SkewY => "skew-y",
        MotionProperty::RotateX => "rotate-x",
        MotionProperty::RotateY => "rotate-y",
        MotionProperty::Perspective => "perspective",
        MotionProperty::OriginX => "origin-x",
        MotionProperty::OriginY => "origin-y",
        MotionProperty::ShadowOffset => "shadow-offset",
        MotionProperty::ShadowOffsetX => "shadow-offset-x",
        MotionProperty::ShadowOffsetY => "shadow-offset-y",
        MotionProperty::ShadowBlur => "shadow-blur",
        MotionProperty::ShadowSpread => "shadow-spread",
        MotionProperty::ShadowColor => "shadow-color",
        MotionProperty::InsetShadowOffsetX => "inset-shadow-offset-x",
        MotionProperty::InsetShadowOffsetY => "inset-shadow-offset-y",
        MotionProperty::InsetShadowBlur => "inset-shadow-blur",
        MotionProperty::InsetShadowSpread => "inset-shadow-spread",
        MotionProperty::InsetShadowColor => "inset-shadow-color",
        MotionProperty::MaterialParam(_) => "material-param",
    }
}

/// Convert a [`fret_core::behaviors::Animation`] into an editable [`TimelineDoc`] at `frame_rate`.
///
/// - Scalar [`KeyframeTrack`]s become [`CurveTrack`]s with matching interpolation/Bézier tangents.
/// - Color [`KeyframeTrack`]s (`UiValue::Color`) expand into a 4-track [`ChannelGroup::ColorRgba`].
/// - [`fret_core::behaviors::AnimationMarker`]s become a [`MarkerTrack`].
pub fn animation_to_timeline_doc(
    animation: &Animation,
    frame_rate: FrameRate,
) -> Result<TimelineDoc> {
    let mut doc = TimelineDoc::new(DocId(1));
    let timebase = Timebase {
        frame_rate,
        ..Timebase::default()
    };
    doc.set_timebase(timebase)?;
    let tps = doc.timebase().ticks_per_second as f64;
    let duration_secs = if animation.duration.is_finite() && animation.duration > 0.0 {
        f64::from(animation.duration)
    } else {
        1.0
    };
    let offset_to_tick = |offset: f32| -> Tick {
        let clamped = f64::from(offset.clamp(0.0, 1.0));
        Tick((clamped * duration_secs * tps).round() as i64)
    };

    for track in &animation.tracks {
        let frames = track.frames();
        if frames.is_empty() {
            continue;
        }
        let is_color = frames.iter().all(|(_, v)| matches!(v, UiValue::Color(_)));
        if is_color {
            let group = doc.add_track(None, TrackKind::Group)?;
            doc.set_track_properties(
                group,
                TrackProperties {
                    name: property_name(track.property()).into(),
                    ..Default::default()
                },
            )?;
            let mut channel_ids = [TrackId::from_raw(0, 0); 4];
            for (ch, suffix) in ["R", "G", "B", "A"].into_iter().enumerate() {
                let mut curve = CurveTrack::default();
                for (idx, (offset, val)) in frames.iter().enumerate() {
                    let UiValue::Color(c) = *val else { continue };
                    let comp = [c.r, c.g, c.b, c.a][ch];
                    let tick = offset_to_tick(*offset);
                    let next = frames.get(idx + 1).map(|(o, v)| {
                        let next_c = match *v {
                            UiValue::Color(nc) => [nc.r, nc.g, nc.b, nc.a][ch],
                            _ => comp,
                        };
                        (offset_to_tick(*o), f64::from(next_c))
                    });
                    let tangent = tangent_from_curve(animation.curve, tick, f64::from(comp), next);
                    curve.insert_key(CurveKey::new(tick, f64::from(comp), tangent))?;
                }
                let tid = doc.add_track(Some(group), TrackKind::Curve(curve))?;
                doc.set_track_properties(
                    tid,
                    TrackProperties {
                        name: format!("{}.{suffix}", property_name(track.property())),
                        ..Default::default()
                    },
                )?;
                channel_ids[ch] = tid;
            }
            doc.add_channel_group(ChannelGroup::ColorRgba(channel_ids))?;
            continue;
        }

        let mut curve = CurveTrack::default();
        let mut scalar_points: Vec<(Tick, f64)> = Vec::with_capacity(frames.len());
        for (offset, val) in frames {
            if let Some(v) = scalar_from_ui_value(val) {
                scalar_points.push((offset_to_tick(*offset), v));
            }
        }
        if scalar_points.is_empty() {
            continue;
        }
        let mut keys = Vec::with_capacity(scalar_points.len());
        for (i, &(tick, value)) in scalar_points.iter().enumerate() {
            let next = scalar_points.get(i + 1).copied();
            let tangent = tangent_from_curve(animation.curve, tick, value, next);
            keys.push(CurveKey::new(tick, value, tangent));
        }
        // Populate incoming Bézier handles for CubicBezier segments.
        if let Curve::CubicBezier(_, _, x2, y2) = animation.curve {
            for i in 1..keys.len() {
                let dt = (keys[i].tick.0 - keys[i - 1].tick.0) as f64;
                let dv = keys[i].value - keys[i - 1].value;
                if dt > 0.0 {
                    keys[i].tangent.in_dt = -(1.0 - f64::from(x2)) * dt;
                    keys[i].tangent.in_dv = -(1.0 - f64::from(y2)) * dv;
                }
            }
        }
        for key in keys {
            curve.insert_key(key)?;
        }
        let tid = doc.add_track(None, TrackKind::Curve(curve))?;
        doc.set_track_properties(
            tid,
            TrackProperties {
                name: property_name(track.property()).into(),
                ..Default::default()
            },
        )?;
    }

    if !animation.markers.is_empty() {
        let mtrack = doc.add_track(None, TrackKind::Marker(MarkerTrack::default()))?;
        for (idx, marker) in animation.markers.iter().enumerate() {
            let tick = offset_to_tick(marker.offset());
            let range = TickRange::try_new(tick, Tick::ZERO)?;
            doc.add_marker(
                mtrack,
                Marker::new(
                    range,
                    PayloadId(idx as u64 + 1),
                    format!("Marker {}", idx + 1),
                ),
            )?;
        }
    }

    Ok(doc)
}

fn tangent_from_curve(
    curve: Curve,
    tick: Tick,
    value: f64,
    next: Option<(Tick, f64)>,
) -> KeyTangent {
    match curve {
        Curve::Linear => KeyTangent {
            interpolation: Interpolation::Linear,
            tangent_mode: TangentMode::Vector,
            ..KeyTangent::default()
        },
        Curve::Steps(_, _) => KeyTangent {
            interpolation: Interpolation::Constant,
            tangent_mode: TangentMode::Free,
            ..KeyTangent::default()
        },
        Curve::CubicBezier(x1, y1, _, _) => {
            let (out_dt, out_dv) = match next {
                Some((nt, nv)) if nt > tick => {
                    let dt = (nt.0 - tick.0) as f64;
                    let dv = nv - value;
                    (f64::from(x1) * dt, f64::from(y1) * dv)
                }
                _ => (0.0, 0.0),
            };
            KeyTangent {
                interpolation: Interpolation::CubicBezier,
                tangent_mode: TangentMode::Free,
                out_dt,
                out_dv,
                ..KeyTangent::default()
            }
        }
        Curve::Spring { .. } => KeyTangent {
            interpolation: Interpolation::CubicBezier,
            tangent_mode: TangentMode::AutoClamped,
            ..KeyTangent::default()
        },
    }
}

/// Convert a scalar [`CurveTrack`] segment inside `range` into a [`fret_core::behaviors::Animation`]
/// targeting `property`.
///
/// Returns `None` if `track` is not a curve track, `range` is empty, or no keys lie inside `range`.
pub fn timeline_doc_to_animation(
    doc: &TimelineDoc,
    track: TrackId,
    range: TickRange,
    property: MotionProperty,
) -> Option<Animation> {
    let curve = doc.curve_track(track).ok()?;
    let span_ticks = range.duration().0;
    if span_ticks <= 0 {
        return None;
    }
    let tps = doc.timebase().ticks_per_second;
    if tps <= 0 {
        return None;
    }
    let duration = (span_ticks as f64 / tps as f64) as f32;
    if !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    let start = range.start();
    let end = range.end();
    let times = curve.times();
    let values = curve.values();
    let tangents = curve.tangents();

    let first = times.partition_point(|&t| t < start);
    let last = times.partition_point(|&t| t <= end);
    if first >= last {
        return None;
    }

    let mut stops: Vec<(f32, UiValue, usize)> = Vec::with_capacity(last - first);
    for idx in first..last {
        let offset = ((times[idx].0 - start.0) as f64 / span_ticks as f64).clamp(0.0, 1.0) as f32;
        if let Some(prev) = stops.last()
            && offset <= prev.0
        {
            continue;
        }
        stops.push((offset, ui_value_for_property(property, values[idx]), idx));
    }
    if stops.is_empty() {
        return None;
    }

    let frames: Vec<(f32, UiValue)> = stops.iter().map(|(o, v, _)| (*o, v.clone())).collect();
    let mut kf_track = KeyframeTrack::new(property, frames).ok()?;

    for pair in stops.windows(2) {
        let (o0, _, i0) = &pair[0];
        let (_, _, i1) = &pair[1];
        let t0 = tangents[*i0];
        let t1 = tangents[*i1];
        let seg_curve = match t0.interpolation {
            Interpolation::Constant => Curve::Steps(1, false),
            Interpolation::Linear => Curve::Linear,
            Interpolation::CubicBezier | Interpolation::Easing(_) => {
                let dt = (times[*i1].0 - times[*i0].0) as f64;
                let dv = values[*i1] - values[*i0];
                if dt > 0.0 && dv.abs() > 1e-9 {
                    let x1 = (t0.out_dt / dt).clamp(0.0, 1.0) as f32;
                    let y1 = (t0.out_dv / dv) as f32;
                    let x2 = (1.0 + t1.in_dt / dt).clamp(0.0, 1.0) as f32;
                    let y2 = (1.0 + t1.in_dv / dv) as f32;
                    if [x1, y1, x2, y2].into_iter().all(f32::is_finite) {
                        Curve::CubicBezier(x1, y1, x2, y2)
                    } else {
                        Curve::Linear
                    }
                } else {
                    Curve::Linear
                }
            }
        };
        if seg_curve != Curve::Linear {
            kf_track = kf_track.with_stop_curve(*o0, seg_curve).ok()?;
        }
    }

    Some(Animation::default().with(|anim| {
        anim.duration = duration;
        anim.tracks = vec![kf_track];
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dopesheet::{
        FLICKS_PER_SECOND,
        model::{DiscreteTrack, Marker, MarkerTrack},
    };
    use fret_core::{
        ActionId, CueId, HapticKind, NodeKind, NodeStyle, SurfaceOrigin, TransactionId,
        behaviors::Animation, input::CueSpec,
    };
    use fret_render::Color;

    fn curve_doc() -> (TimelineDoc, TrackId, [TrackId; 4]) {
        let mut doc = TimelineDoc::new(DocId(99));
        let mut opacity = CurveTrack::default();
        opacity
            .insert_key(CurveKey::new(
                Tick(0),
                0.0,
                KeyTangent {
                    interpolation: Interpolation::Linear,
                    ..Default::default()
                },
            ))
            .unwrap();
        opacity
            .insert_key(CurveKey::new(
                Tick(FLICKS_PER_SECOND),
                1.0,
                KeyTangent {
                    interpolation: Interpolation::Linear,
                    ..Default::default()
                },
            ))
            .unwrap();
        let opacity_id = doc.add_track(None, TrackKind::Curve(opacity)).unwrap();

        let mut rgba = [TrackId::from_raw(0, 0); 4];
        for (i, (v0, v1)) in [(0.0, 1.0), (0.5, 0.5), (1.0, 0.0), (0.5, 1.0)]
            .into_iter()
            .enumerate()
        {
            let mut c = CurveTrack::default();
            c.insert_key(CurveKey::new(
                Tick(0),
                v0,
                KeyTangent {
                    interpolation: Interpolation::Linear,
                    ..Default::default()
                },
            ))
            .unwrap();
            c.insert_key(CurveKey::new(
                Tick(FLICKS_PER_SECOND),
                v1,
                KeyTangent {
                    interpolation: Interpolation::Linear,
                    ..Default::default()
                },
            ))
            .unwrap();
            rgba[i] = doc.add_track(None, TrackKind::Curve(c)).unwrap();
        }
        (doc, opacity_id, rgba)
    }

    #[test]
    fn motion_driver_applies_scalar_and_rgba_with_zero_warmed_allocations() {
        let (doc, opacity_id, rgba) = curve_doc();
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut driver = DopesheetMotionDriver::new();
        assert!(driver.bind_scalar(&mut tree, opacity_id, node, MotionProperty::Opacity));
        assert!(driver.bind_rgba(&mut tree, rgba, node, MotionProperty::Background));
        assert_eq!(driver.active_count(), 2);

        let mut scratch = PlaybackScratch::new();
        let half = TickReal::from_tick(Tick(FLICKS_PER_SECOND / 2));
        assert_eq!(
            driver
                .apply_at(&doc, half, &mut scratch, &mut tree)
                .unwrap(),
            2
        );
        let op = tree.motion_sample(node, MotionProperty::Opacity).unwrap();
        assert!((op[0] - 0.5).abs() < 1e-5);
        let bg = tree
            .motion_sample(node, MotionProperty::Background)
            .unwrap();
        // At t=0.5: r=0.5, g=0.5, b=0.5, a=0.75 -> premultiplied [0.375, 0.375, 0.375, 0.75]
        assert!((bg[3] - 0.75).abs() < 1e-5);
        assert!((bg[0] - 0.375).abs() < 1e-5);

        // Warmed steady-state apply_at must allocate 0 bytes!
        let quarter = TickReal::from_tick(Tick(FLICKS_PER_SECOND / 4));
        let stats = allocation_counter::measure(|| {
            assert_eq!(
                driver
                    .apply_at(&doc, quarter, &mut scratch, &mut tree)
                    .unwrap(),
                2
            );
            assert_eq!(
                driver
                    .apply_at(&doc, half, &mut scratch, &mut tree)
                    .unwrap(),
                2
            );
        });
        assert_eq!(stats.count_total, 0);

        driver.release_all(&mut tree);
        assert_eq!(driver.active_count(), 0);
        assert!(!tree.motion_sample_leased(node, MotionProperty::Opacity));
    }

    #[test]
    fn playback_cue_dispatcher_emits_cues_and_actions_on_marker_and_discrete_crossings() {
        let mut doc = TimelineDoc::new(DocId(100));
        let mut disc = DiscreteTrack::default();
        disc.insert_key(Tick(500), PayloadId(42)).unwrap();
        let disc_track = doc.add_track(None, TrackKind::Discrete(disc)).unwrap();
        let marker_track = doc
            .add_track(None, TrackKind::Marker(MarkerTrack::default()))
            .unwrap();
        doc.add_marker(
            marker_track,
            Marker::new(
                TickRange::try_new(Tick(600), Tick(200)).unwrap(),
                PayloadId(7),
                "Footstep".into(),
            ),
        )
        .unwrap();

        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_cue_capacity(16);
        tree.set_cue(
            node,
            CueTrigger::AnimationMarker,
            Some(CueSpec::new(CueId("footstep".into())).with_haptic(HapticKind::Light)),
        );

        let intervals = [EvalInterval {
            start: TickReal::ZERO,
            delta: TickReal::from_tick(Tick(1000)),
            ..Default::default()
        }];
        let targets = [
            MotionCueTarget::new(disc_track, node),
            MotionCueTarget::new(marker_track, node),
        ];
        let mut scratch = Vec::new();
        let surface = SurfaceOrigin::new(tree.id(), node);
        let count = dispatch_playback_cues(
            &doc,
            &intervals,
            ReadView::Committed,
            &targets,
            &mut scratch,
            &mut tree,
            |hit, target| {
                Some(UiAction::Trigger {
                    source: target.node,
                    action: ActionId(1),
                    payload: Some(UiValue::I64(hit.timeline_time.floor_tick().as_i64())),
                    source_kind: target.source_kind,
                    seat: target.seat,
                    surface,
                    tx: TransactionId(0),
                    point: None,
                    command_context: None,
                })
            },
        )
        .unwrap();
        // 1 discrete hit + marker start + marker end = 3 hits.
        assert_eq!(count, 3);
        assert_eq!(tree.drain_cues().count(), 3);
        assert_eq!(tree.drain_actions().count(), 3);
    }

    #[test]
    fn animation_and_timeline_doc_round_trip_scalar_and_color() {
        let mut kf = KeyframeTrack::new(
            MotionProperty::TranslateX,
            vec![
                (0.0, UiValue::Length(Length::Px(0.0))),
                (0.5, UiValue::Length(Length::Px(120.0))),
                (1.0, UiValue::Length(Length::Px(240.0))),
            ],
        )
        .unwrap();
        kf = kf
            .with_stop_curve(0.0, Curve::CubicBezier(0.25, 0.1, 0.25, 1.0))
            .unwrap();
        let color_kf = KeyframeTrack::new(
            MotionProperty::Background,
            vec![
                (0.0, UiValue::Color(Color::from_srgb8(255, 0, 0, 255))),
                (1.0, UiValue::Color(Color::from_srgb8(0, 0, 255, 255))),
            ],
        )
        .unwrap();
        let anim = Animation::default().with(|anim| {
            anim.duration = 2.0;
            anim.curve = Curve::CubicBezier(0.25, 0.1, 0.25, 1.0);
            anim.tracks = vec![kf, color_kf];
        });

        let doc = animation_to_timeline_doc(&anim, FrameRate::try_new(60, 1).unwrap()).unwrap();
        assert_eq!(doc.channel_groups().count(), 1);

        let tx_track = doc
            .tracks()
            .find_map(|(id, e)| (e.properties().name == "translate-x").then_some(id))
            .unwrap();
        let range = TickRange::try_new(Tick::ZERO, Tick(FLICKS_PER_SECOND * 2)).unwrap();
        let back =
            timeline_doc_to_animation(&doc, tx_track, range, MotionProperty::TranslateX).unwrap();
        assert!((back.duration - 2.0).abs() < 1e-4);
        assert_eq!(back.tracks.len(), 1);
        assert_eq!(back.tracks[0].frames().len(), 3);
        assert_eq!(
            back.tracks[0].frames()[1],
            (0.5, UiValue::Length(Length::Px(120.0)))
        );
    }
}
