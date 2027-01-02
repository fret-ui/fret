mod input;
mod projection;
mod scroll;
mod slider;
mod specs;

pub(crate) use specs::{SCROLL_AREA, SCROLL_BAR, SLIDER};

use std::{cmp::Ordering, time::Duration};

use fret_core::{
    ChangeReason, ChangeSource, EditPhase, FocusMode, InputEvent, KeyCode, NavDirection, NodeId,
    OccupantId, PointerButton, PointerFilter, PointerId, PseudoState as P, ScrollWriteLease,
    SeatId, TransactionId, UiTree,
    behaviors::Interaction,
    input::{
        ArenaCandidateId, CandidateState, ControlKeys, DragAxis, GestureCollector, GestureSpec,
        OwnerStamp, PointerLockCursor, SequencePhase,
    },
    layout::{AxisSizing, Length, Position},
    semantics::{Orientation, SemanticActionRequest, SemanticsActions as A, SemanticsNumeric},
};
use fret_data::{DataStore, UiValue, frame::SettlementOutcome};
use fret_render::Rect;
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    BaseRuntime, ControlEvent, ControlInput, ControlState, PointerContact, RoutedInput,
    authored_order,
};
use crate::{
    ControlId, ControlKind, ControlProjector, EditKey, EditOrigin, EditProposal, PartId,
    controls::{
        Behavior, ControlAdmission,
        pointer_lease::{PointerLease, PointerLeaseExt, PointerRoute},
        props::{TypedProps, scalar},
        split_pane::{Sizes as SplitValues, SplitPane, project_cursor},
    },
    logical_axis::{
        axis_step, drag_sign, horizontal_reversed, inline_step, is_rtl, track_reversed,
    },
    projector::Projection,
    registry::HANDLE,
};

use scroll::{
    BarParts, Scroll, ScrollBar, ScrollOverlay, Visibility, absolute, area_track_bounds,
    axis_index, combined_edges, keys_for_axis, overflow_attrs, place_fill, place_thumb,
    prepare_scroll_parts, segment, set_bounds, thumb_travel, track_content_bounds, with_segment,
};
use slider::{
    Collision, Domain, Slider, SliderEdit, SwapFocus, decimal_add, decimal_mul_steps,
    thumb_editable,
};
use specs::{
    AREA_THUMBS, AREA_TRACKS, AXES, EXACT_F64_INTEGER, FILL, MAX_EXACT_DECIMAL_POWER,
    NUMERIC_ACTIONS, SCROLL_FADE, SCROLL_HIDDEN, SCROLL_IDLE, THUMB, TRACK, VIEWPORT,
};

#[derive(Debug)]
enum Model {
    Slider(Slider),
    Split(Box<SplitPane>),
    Bar(ScrollBar),
    Area([Scroll; 2]),
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    lease: PointerLease,
    original_target: NodeId,
    axis: Orientation,
    base: f64,
    grab: f64,
    point: [f32; 2],
    candidate: ArenaCandidateId,
    capture: RangeCapture,
    viewport: Option<(NodeId, u64)>,
    scroll_lease: Option<ScrollWriteLease>,
    track: NodeId,
    pointer_sample: Option<f64>,
    slider_revalidate: bool,
    split_revision: Option<u32>,
}

impl Drag {
    fn target(self) -> NodeId {
        self.lease.owner().node()
    }

    fn capture_owner(self) -> OccupantId {
        match self.capture {
            RangeCapture::Pending { pressed, .. } => pressed,
            RangeCapture::Editing => self.lease.owner(),
        }
    }

    fn retire(self, tree: &mut UiTree) {
        self.lease.retire_candidate(tree, self.candidate);
    }
}

#[derive(Clone, Copy, Debug)]
enum RangeCapture {
    Pending {
        pressed: OccupantId,
        track_tap: bool,
    },
    Editing,
}

#[derive(Clone, Copy)]
struct Target {
    node: NodeId,
    axis: Orientation,
}

struct RangePress {
    hit: OccupantId,
    target: Target,
    track: NodeId,
    base: f64,
    grab: f64,
    viewport: Option<(NodeId, u64)>,
    spec: GestureSpec,
    immediate: bool,
    track_tap: bool,
    split_revision: Option<u32>,
}

impl RangePress {
    fn drag(self, lease: PointerLease, point: [f32; 2], candidate: ArenaCandidateId) -> Drag {
        Drag {
            lease,
            original_target: self.target.node,
            axis: self.target.axis,
            base: self.base,
            grab: self.grab,
            point,
            candidate,
            capture: RangeCapture::Pending {
                pressed: self.hit,
                track_tap: self.track_tap,
            },
            viewport: self.viewport,
            scroll_lease: None,
            track: self.track,
            pointer_sample: None,
            slider_revalidate: false,
            split_revision: self.split_revision,
        }
    }
}

#[derive(Clone, Copy)]
struct TrackGeometry {
    node: NodeId,
    start: f64,
    travel: f64,
}

impl TrackGeometry {
    fn coordinate(self, tree: &UiTree, axis: Orientation, point: [f32; 2]) -> Option<f64> {
        let value = f64::from(tree.layout_point(self.node, point)?[axis_index(axis)]);
        value.is_finite().then_some(value)
    }
}

#[derive(Debug)]
pub(crate) struct Range {
    model: Model,
    overlay: Option<ScrollOverlay>,
    axis: Orientation,
    step: f64,
    min_thumb: f64,
    drag: Option<Drag>,
    scroll_reset_keys: Option<(Option<SmolStr>, Option<SmolStr>)>,
}

impl Range {
    pub fn new(kind: ControlKind) -> Self {
        let (model, axis, step) = match kind {
            ControlKind::Slider => (
                Model::Slider(Slider {
                    domain: Domain {
                        min: 0.0,
                        max: 100.0,
                        step: 1.0,
                    },
                    decimal_scale: Some(1.0),
                    collision: Collision::None,
                    gap_steps: 0.0,
                    large_step: 10.0,
                    thumbs: SmallVec::new(),
                    pending_focus: None,
                }),
                Orientation::Horizontal,
                1.0,
            ),
            ControlKind::SplitPane | ControlKind::ResizablePanelGroup => (
                Model::Split(Box::new(SplitPane::new(kind))),
                Orientation::Horizontal,
                0.05,
            ),
            ControlKind::ScrollBar => (
                Model::Bar(ScrollBar::default()),
                Orientation::Vertical,
                40.0,
            ),
            ControlKind::ScrollArea => (
                Model::Area([Scroll::default(); 2]),
                Orientation::Vertical,
                40.0,
            ),
            _ => unreachable!("non-range control kind"),
        };
        Self {
            model,
            overlay: None,
            axis,
            step,
            min_thumb: 0.0,
            drag: None,
            scroll_reset_keys: None,
        }
    }

    pub(super) fn scroll_reset_key_changed(
        &self,
        tree: &UiTree,
        root: NodeId,
        viewport: Option<NodeId>,
    ) -> bool {
        let Some((prev_root, prev_viewport)) = &self.scroll_reset_keys else {
            return false;
        };
        let next_root = tree.key(root);
        let next_viewport = viewport.and_then(|node| tree.key(node));
        prev_root.as_deref() != next_root || prev_viewport.as_deref() != next_viewport
    }

    pub(in crate::runtime) fn sync_reveal_contrast(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        root: NodeId,
    ) {
        let high_contrast =
            crate::controls::surface_high_contrast(tree, store, super::presenting_root(tree, root));
        if let Model::Split(split) = &mut self.model {
            split.env_high_contrast = high_contrast;
        }
        if let Some(overlay) = &mut self.overlay {
            overlay.env_high_contrast = high_contrast;
        }
    }

    pub(crate) fn sync_overlay_contrast(
        &mut self,
        tree: &UiTree,
        store: Option<&DataStore>,
        root: NodeId,
    ) -> bool {
        let Some(overlay) = &mut self.overlay else {
            return false;
        };
        if let Some(store) = store {
            overlay.env_high_contrast = crate::controls::surface_high_contrast(
                tree,
                store,
                super::presenting_root(tree, root),
            );
        }
        overlay.visibility != Visibility::Never && overlay.contrast_changed(tree, root)
    }

    pub fn configure(&mut self, prop: TypedProps<'_>) {
        let step = prop.positive("step");
        self.min_thumb = prop
            .length_px_or_scalar("min-thumb-length")
            .unwrap_or_default()
            .max(0.0);
        if matches!(self.model, Model::Bar(_) | Model::Area(_)) {
            let visibility = prop.smol_str("visibility");
            if visibility.as_deref().is_some() || self.overlay.is_some() {
                let visibility = match visibility.as_deref() {
                    Some("hover") => Visibility::Hover,
                    Some("scrolling") => Visibility::Scrolling,
                    Some("never") => Visibility::Never,
                    _ => Visibility::Always,
                };
                self.overlay
                    .get_or_insert(ScrollOverlay {
                        visibility,
                        env_high_contrast: false,
                        last_high_contrast: false,
                        held: [false; 2],
                        idle: [SCROLL_HIDDEN; 2],
                    })
                    .visibility = visibility;
            }
        }
        let default_axis = if matches!(self.model, Model::Bar(_) | Model::Area(_)) {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        };
        self.axis = prop.orientation("orientation", default_axis);
        self.step = match &mut self.model {
            Model::Slider(slider) => {
                let previous = (slider.domain, slider.gap_steps, slider.collision);
                let [min, max] = prop.numeric_bounds(0.0, 100.0);
                let max = if (max - min).is_finite() { max } else { min };
                let step = step.unwrap_or_else(|| {
                    if max > min {
                        ((max - min) * 0.01).max(f64::MIN_POSITIVE)
                    } else {
                        1.0
                    }
                });
                slider.domain = Domain { min, max, step };
                slider.decimal_scale = slider.domain.decimal_scale();
                slider.large_step = prop
                    .positive("large-step")
                    .unwrap_or_else(|| decimal_mul_steps(step, 10.0).min(f64::MAX));
                slider.gap_steps = prop.f64("min-steps-between-values", 0.0).max(0.0).floor();
                slider.collision = match prop.smol_str("collision").as_deref() {
                    Some("push") => Collision::Push,
                    Some("swap") => Collision::Swap,
                    _ => Collision::None,
                };
                if let Some(drag) = &mut self.drag
                    && previous != (slider.domain, slider.gap_steps, slider.collision)
                {
                    drag.pointer_sample = None;
                    drag.slider_revalidate = true;
                }
                step
            }
            Model::Split(split) => split.configure(&prop),
            Model::Bar(bar) => {
                let content = prop.length_px_or_scalar("content-size");
                let viewport = prop.length_px_or_scalar("viewport-size");
                bar.has_metrics = content.is_some() || viewport.is_some();
                let scroll = &mut bar.virtual_metrics;
                scroll.page = viewport.unwrap_or_default().max(0.0);
                scroll.limit = (content.unwrap_or_default() - scroll.page).max(0.0);
                step.unwrap_or(40.0)
            }
            Model::Area(_) => step.unwrap_or(40.0),
        };
    }

    pub fn default_value(&self) -> UiValue {
        match &self.model {
            Model::Slider(slider) => slider.encode(slider.values(&UiValue::Null), &UiValue::Null),
            Model::Split(split) => split.default_value(),
            Model::Bar(_) => UiValue::F64(0.0),
            Model::Area(_) => UiValue::Null,
        }
    }

    pub fn accepts(&self, value: &UiValue) -> bool {
        match &self.model {
            Model::Slider(slider) => {
                let count = slider.thumbs.len().max(1);
                let values = crate::controls::props::list_or_single(value);
                values.len() == count && values.iter().all(|value| scalar(value).is_some())
            }
            Model::Split(split) => split.accepts(value),
            Model::Bar(_) => scalar(value).is_some(),
            Model::Area(_) => *value == UiValue::Null,
        }
    }

    fn sync(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        parts: &[crate::PartBinding],
        value: &UiValue,
    ) {
        let part = |name| {
            parts
                .iter()
                .find(|binding| binding.owner.part == name)
                .map(|binding| binding.node)
        };
        match &mut self.model {
            Model::Slider(slider) => {
                for thumb in slider.thumbs.iter().copied().chain(part(FILL)) {
                    absolute(tree, thumb);
                }
            }
            Model::Split(split) => split.sync(
                tree,
                root,
                self.axis,
                value,
                self.step,
                self.drag
                    .filter(|drag| matches!(drag.capture, RangeCapture::Editing))
                    .map(|drag| (drag.base, drag.pointer_sample.unwrap_or(drag.base))),
            ),
            Model::Bar(bar) => {
                let viewport = part(VIEWPORT);
                let track = part(TRACK);
                let thumb = part(THUMB);
                // A portal keeps the collection's option parts under their own controller.
                // Without explicit logical metrics the bar drives its host viewport directly.
                let host = tree
                    .parent(root)
                    .and_then(|layer| tree.portal_host(layer))
                    .map(|host| host.panel())
                    .filter(|&node| tree.scroll_viewport_rect(node).is_some());
                bar.portal_viewport = host.filter(|_| viewport.is_none() && !bar.has_metrics);
                let scroll = if let Some(viewport) = viewport.or(bar.portal_viewport) {
                    Scroll::from_viewport(tree, viewport, self.axis)
                } else {
                    let mut scroll = bar.virtual_metrics;
                    scroll.offset = scroll
                        .domain(self.step)
                        .numeric(scalar(value).unwrap_or_default())
                        .value();
                    scroll
                };
                // A virtual bar portalled over a scroll view keeps its logical
                // range, but its visibility follows the actual laid-out content.
                if viewport.is_none()
                    && let Some(host) = host
                {
                    let limit = tree.scroll_limit(host)[axis_index(self.axis)];
                    tree.set_control_hidden(root, limit == 0.0);
                }
                prepare_scroll_parts(tree, viewport, track, thumb);
                if let Some(host) = bar.portal_viewport {
                    for node in track.into_iter().chain(thumb) {
                        tree.set_wheel_scroll_target(node, Some(host));
                    }
                }
                if let Some(overlay) = &mut self.overlay {
                    overlay.project(
                        tree,
                        root,
                        0,
                        [track, thumb],
                        scroll,
                        scroll.offset != bar.current.offset,
                        self.drag.is_some(),
                    );
                }
                bar.current = scroll;
            }
            Model::Area(axes) => {
                let viewport = part(VIEWPORT);
                let root_key = tree.key(root);
                let viewport_key = viewport.and_then(|node| tree.key(node));
                match &mut self.scroll_reset_keys {
                    None => {
                        self.scroll_reset_keys =
                            Some((root_key.map(SmolStr::new), viewport_key.map(SmolStr::new)));
                    }
                    Some((prev_root, prev_viewport))
                        if prev_root.as_deref() != root_key
                            || prev_viewport.as_deref() != viewport_key =>
                    {
                        *prev_root = root_key.map(SmolStr::new);
                        *prev_viewport = viewport_key.map(SmolStr::new);
                        if let Some(viewport) = viewport {
                            let _ = tree.set_scroll_offset(viewport, [0.0, 0.0]);
                        }
                    }
                    Some(_) => {}
                }
                for (index, &axis) in AXES.iter().enumerate() {
                    let scroll = viewport.map_or_else(Scroll::default, |viewport| {
                        Scroll::from_viewport(tree, viewport, axis)
                    });
                    let track = part(AREA_TRACKS[index]);
                    let thumb = part(AREA_THUMBS[index]);
                    prepare_scroll_parts(tree, viewport, track, thumb);
                    if let Some(overlay) = &mut self.overlay {
                        overlay.project(
                            tree,
                            root,
                            index,
                            [track, thumb],
                            scroll,
                            scroll.offset != axes[index].offset,
                            self.drag.is_some_and(|drag| drag.axis == axis),
                        );
                    }
                    axes[index] = scroll;
                }
            }
        }
    }

    pub(crate) fn clear_part_layout(&mut self, tree: &mut UiTree, part: PartId) {
        if let Model::Split(split) = &mut self.model {
            split.clear_part_layout(tree, part);
        }
    }

    pub(crate) fn clear_layout(&mut self, tree: &mut UiTree) {
        if let Model::Split(split) = &mut self.model {
            split.clear_layout(tree);
        }
    }

    pub(crate) fn split_layout_stale(&self, tree: &UiTree) -> bool {
        matches!(&self.model, Model::Split(split) if split.layout_stale(tree))
    }

    fn target(&self, control: &ControlState, node: NodeId) -> Option<Target> {
        let axis = match &self.model {
            Model::Slider(slider) if slider.thumbs.contains(&node) => self.axis,
            Model::Split(split) if split.is_handle(node) => self.axis,
            Model::Bar(_) if control.part(THUMB) == Some(node) => self.axis,
            Model::Area(_) => {
                AXES[AREA_THUMBS
                    .iter()
                    .position(|&part| control.part(part) == Some(node))?]
            }
            _ => return None,
        };
        Some(Target { node, axis })
    }

    fn track(&self, control: &ControlState, target: Target) -> Option<NodeId> {
        match &self.model {
            Model::Slider(_) | Model::Bar(_) => control.part(TRACK),
            Model::Split(_) => Some(control.root),
            Model::Area(_) => control
                .part(AREA_TRACKS[axis_index(target.axis)])
                .or(Some(target.node)),
        }
    }

    fn pick(
        &self,
        tree: &UiTree,
        control: &ControlState,
        hit: NodeId,
        point: [f32; 2],
        (surface, seat): (NodeId, SeatId),
    ) -> Option<Target> {
        if let Some(target) = self.target(control, hit) {
            return Some(target);
        }
        match &self.model {
            Model::Slider(slider) if control.part(TRACK) == Some(hit) => {
                let axis = self.axis;
                let coordinate = tree.layout_point(hit, point)?[axis_index(axis)];
                let values = slider.values(control.displayed_value());
                let reversed = self.reversed(tree, hit);
                let node = slider
                    .thumbs
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &thumb)| {
                        let domain = slider.numeric(&values, index, |peer| {
                            ControlAdmission::Routed(surface, seat).allows(
                                tree,
                                peer,
                                Interaction::Edit,
                            )
                        });
                        if domain.min() >= domain.max()
                            || !ControlAdmission::Routed(surface, seat).allows(
                                tree,
                                thumb,
                                Interaction::Edit,
                            )
                        {
                            return None;
                        }
                        let [start, length] = segment(tree.bounds(thumb)?, axis);
                        let delta = coordinate - (start + length * 0.5);
                        let upward = if delta == 0.0 {
                            values[index] < domain.max()
                        } else {
                            (delta > 0.0) != reversed
                        };
                        let directional_order = if upward { usize::MAX - index } else { index };
                        Some((thumb, delta.abs(), directional_order))
                    })
                    .min_by(|left, right| left.1.total_cmp(&right.1).then(left.2.cmp(&right.2)))?
                    .0;
                Some(Target { node, axis })
            }
            Model::Bar(_) if control.part(TRACK) == Some(hit) => Some(Target {
                node: control.part(THUMB)?,
                axis: self.axis,
            }),
            Model::Area(_) => {
                let index = AREA_TRACKS
                    .iter()
                    .position(|&part| control.part(part) == Some(hit))?;
                Some(Target {
                    node: control.part(AREA_THUMBS[index])?,
                    axis: AXES[index],
                })
            }
            _ => None,
        }
    }

    fn scroll_target(&self, control: &ControlState) -> Option<NodeId> {
        match &self.model {
            Model::Bar(bar) => bar.portal_viewport.or_else(|| control.part(VIEWPORT)),
            _ => control.part(VIEWPORT),
        }
    }

    fn viewport_track(
        &self,
        tree: &UiTree,
        control: &ControlState,
        viewport: NodeId,
        bar: NodeId,
        axis: Orientation,
    ) -> Option<Rect> {
        let bounds = area_track_bounds(tree, viewport, bar, axis)?;
        let Model::Area(axes) = &self.model else {
            return Some(bounds);
        };
        let other = 1 - axis_index(axis);
        if axes[other].limit == 0.0 {
            return Some(bounds);
        }
        let corner = control
            .part(AREA_TRACKS[other])
            .or_else(|| control.part(AREA_THUMBS[other]))
            .and_then(|part| area_track_bounds(tree, viewport, part, AXES[other]))
            .map_or(0.0, |rect| segment(rect, axis)[1]);
        let [start, length] = segment(bounds, axis);
        let inset = if horizontal_reversed(axis, is_rtl(tree, viewport)) {
            corner
        } else {
            0.0
        };
        Some(with_segment(
            bounds,
            axis,
            start + inset,
            (length - corner).max(0.0),
        ))
    }

    fn geometry(
        &self,
        tree: &UiTree,
        control: &ControlState,
        target: Target,
    ) -> Option<TrackGeometry> {
        let node = self.track(control, target)?;
        let (start, travel) = match &self.model {
            Model::Split(split) => {
                let extent = split.extent().filter(|extent| *extent > 0.0)?;
                (0.0, split.drag_units(extent))
            }
            Model::Area(_) if node == target.node => {
                let track =
                    self.viewport_track(tree, control, control.part(VIEWPORT)?, node, target.axis)?;
                thumb_travel(tree, target, track)?
            }
            _ => thumb_travel(tree, target, track_content_bounds(tree, node)?)?,
        };
        (travel > 0.0).then_some(TrackGeometry {
            node,
            start,
            travel,
        })
    }

    fn numeric(
        &self,
        target: Target,
        value: &UiValue,
        editable: impl Fn(NodeId) -> bool,
    ) -> Option<SemanticsNumeric> {
        Some(match &self.model {
            Model::Slider(slider) => {
                let index = slider
                    .thumbs
                    .iter()
                    .position(|&thumb| thumb == target.node)?;
                slider.numeric(&slider.values(value), index, editable)
            }
            Model::Split(split) => return split.numeric(target.node, value, self.step),
            Model::Bar(bar) => bar.current.domain(self.step).numeric(bar.current.offset),
            Model::Area(axes) => {
                let scroll = axes[axis_index(target.axis)];
                scroll.domain(self.step).numeric(scroll.offset)
            }
        })
    }

    fn logical_values(&self, value: &UiValue) -> SplitValues {
        if let Model::Slider(slider) = &self.model {
            return slider.values(value).into_iter().collect();
        }
        if let Model::Split(split) = &self.model {
            return split.logical_values(value, self.step);
        }
        scalar(value)
            .map(|v| match &self.model {
                Model::Bar(bar) => bar.current.domain(self.step).numeric(v).value(),
                _ => v,
            })
            .into_iter()
            .collect()
    }

    fn adjust(
        &self,
        control: &ControlState,
        target: Target,
        value: f64,
        editable: impl Fn(NodeId) -> bool,
    ) -> Option<(NodeId, UiValue)> {
        let previous = control.displayed_value();
        if let Model::Split(split) = &self.model {
            return Some((
                target.node,
                split.adjust(target.node, previous, value, self.step, false)?,
            ));
        }
        if let Model::Slider(slider) = &self.model {
            let index = slider
                .thumbs
                .iter()
                .position(|&thumb| thumb == target.node)?;
            let (next, active) =
                slider.adjust(previous, index, SliderEdit::Discrete(value), editable)?;
            return Some((slider.thumbs[active], next));
        }
        let numeric = self.numeric(target, previous, editable)?;
        (!value.is_nan()).then(|| {
            (
                target.node,
                UiValue::F64(value.clamp(numeric.min(), numeric.max())),
            )
        })
    }

    fn pointer_value(
        &self,
        tree: &UiTree,
        control: &ControlState,
        drag: &mut Drag,
        point: [f32; 2],
        revalidate: bool,
    ) -> Option<(NodeId, UiValue)> {
        let target = Target {
            node: drag.target(),
            axis: drag.axis,
        };
        let editable = thumb_editable(tree, control.root, drag.lease.seat());
        if revalidate && let Model::Slider(slider) = &self.model {
            let index = slider.thumbs.iter().position(|&node| node == target.node)?;
            let (next, active) = slider.adjust(
                control.displayed_value(),
                index,
                SliderEdit::Revalidate,
                editable,
            )?;
            drag.slider_revalidate = false;
            return Some((slider.thumbs[active], next));
        }
        let geometry = self.geometry(tree, control, target)?;
        let coordinate = geometry.coordinate(tree, target.axis, point)?;
        let fraction = (coordinate - drag.grab - geometry.start) / geometry.travel;
        let value = match &self.model {
            Model::Slider(slider) => {
                let index = slider.thumbs.iter().position(|&node| node == target.node)?;
                let value = slider.domain.at(if self.reversed(tree, geometry.node) {
                    1.0 - fraction
                } else {
                    fraction
                });
                let edit = SliderEdit::Pointer {
                    value,
                    previous: drag.pointer_sample,
                };
                let (next, active) =
                    slider.adjust(control.displayed_value(), index, edit, editable)?;
                drag.pointer_sample = Some(value);
                drag.slider_revalidate = false;
                return Some((slider.thumbs[active], next));
            }
            Model::Split(split) => {
                let sample =
                    drag.base + fraction * f64::from(drag_sign(target.axis, split.backwards()));
                drag.pointer_sample = Some(sample);
                sample
            }
            Model::Bar(bar) => bar.current.domain(self.step).at(fraction),
            Model::Area(axes) => axes[axis_index(target.axis)].domain(self.step).at(fraction),
        };
        self.adjust(control, target, value, editable)
    }

    fn key_value(
        &self,
        tree: &UiTree,
        control: &ControlState,
        target: Target,
        key: &KeyCode,
        shift: bool,
        seat: SeatId,
    ) -> Option<(NodeId, UiValue)> {
        let editable = thumb_editable(tree, control.root, seat);
        use KeyCode::{Arrow, End, Home, PageDown, PageUp};
        use NavDirection::{Down, Left, Right, Up};
        let numeric = self.numeric(target, control.displayed_value(), &editable)?;
        if let Model::Slider(slider) = &self.model
            && matches!(key, Home | End)
        {
            return slider.edge(
                control.displayed_value(),
                target.node,
                *key == End,
                editable,
            );
        }
        if let Model::Split(split) = &self.model
            && matches!(key, KeyCode::Enter | KeyCode::NumpadEnter)
        {
            return Some((
                target.node,
                split.toggle(target.node, control.displayed_value(), numeric)?,
            ));
        }
        let scroll = match &self.model {
            Model::Bar(bar) => Some(bar.current),
            Model::Area(axes) => Some(axes[axis_index(target.axis)]),
            _ => None,
        };
        if let Some(scroll) = scroll
            && let Some(value) =
                key.scroll_page_offset(numeric.value(), scroll.limit, scroll.page, shift)
        {
            return self.adjust(control, target, value, editable);
        }
        let sign = match (&self.model, key) {
            (_, Home) => return self.adjust(control, target, numeric.min(), editable),
            (_, End) => return self.adjust(control, target, numeric.max(), editable),
            (Model::Slider(_), Arrow(Up)) => 1.0,
            (Model::Slider(_), Arrow(Down)) => -1.0,
            (Model::Slider(_), Arrow(direction @ (Right | Left))) => f64::from(inline_step(
                *direction,
                horizontal_reversed(target.axis, is_rtl(tree, control.part(TRACK)?)),
            )?),
            (Model::Slider(_), PageUp) => 1.0,
            (Model::Slider(_), PageDown) => -1.0,
            (Model::Split(split), Arrow(direction)) => {
                f64::from(axis_step(target.axis, *direction, split.backwards())?)
            }
            (Model::Bar(_) | Model::Area(_), Arrow(direction)) => {
                f64::from(axis_step(target.axis, *direction, false)?)
            }
            _ => return None,
        };
        let step = match &self.model {
            Model::Slider(slider) if matches!(key, PageUp | PageDown) || shift => {
                slider.large_step.max(numeric.step())
            }
            _ => numeric.step(),
        };
        if let Model::Split(split) = &self.model {
            let size = numeric.value() + step * sign;
            return Some((
                target.node,
                split.adjust(
                    target.node,
                    control.displayed_value(),
                    size,
                    self.step,
                    true,
                )?,
            ));
        }
        self.adjust(
            control,
            target,
            if matches!(self.model, Model::Slider(_)) {
                decimal_add(numeric.value(), step * sign)
            } else {
                numeric.value() + step * sign
            },
            editable,
        )
    }

    pub fn semantic(
        &self,
        control: &ControlState,
        target: NodeId,
        request: SemanticActionRequest,
        editable: impl Fn(NodeId) -> bool,
    ) -> Option<(NodeId, UiValue)> {
        let target = self.target(control, target)?;
        let numeric = self.numeric(target, &control.accepted, &editable)?;
        if let Model::Split(split) = &self.model
            && matches!(request.action(), A::INCREMENT | A::DECREMENT)
        {
            let value = numeric.action_value(request.action(), None)?;
            return Some((
                target.node,
                split.adjust(
                    target.node,
                    control.displayed_value(),
                    value,
                    self.step,
                    true,
                )?,
            ));
        }
        let value = match (request.action(), request.numeric()) {
            (A::INCREMENT | A::DECREMENT, Some(value)) if value.is_finite() => value,
            _ => numeric.action_value(request.action(), request.numeric())?,
        };
        if let Model::Slider(slider) = &self.model
            && (value <= numeric.min() || value >= numeric.max())
        {
            return slider.edge(
                control.displayed_value(),
                target.node,
                value >= numeric.max(),
                editable,
            );
        }
        self.adjust(control, target, value, editable)
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn semantic_range(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        seat: SeatId,
        request: SemanticActionRequest,
    ) -> Option<EditKey> {
        if !self.owns(tree, store) {
            return None;
        }
        let (id, _) = self.target(tree, request.target())?;
        self.sync_range(tree, id);
        let control = &self.controls[id];
        let Behavior::Range(range) = &control.behavior else {
            return None;
        };
        let target = range.target(control, request.target())?;
        // AccessKit may also supply a rounded absolute hint. Directional
        // slider actions must use the keyboard's decimal step and thumb choice.
        let (next, value) = if matches!(range.model, Model::Slider(_))
            && matches!(request.action(), A::INCREMENT | A::DECREMENT)
        {
            let direction = if request.action() == A::INCREMENT {
                NavDirection::Up
            } else {
                NavDirection::Down
            };
            range.key_value(
                tree,
                control,
                target,
                &KeyCode::Arrow(direction),
                false,
                seat,
            )?
        } else {
            range.semantic(control, target.node, request, |node| {
                ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Edit)
            })?
        };
        self.commit_range(
            tree,
            store,
            surface,
            id,
            target,
            next,
            seat,
            ChangeSource::Programmatic,
            value,
            fret_core::ChangeReason::Programmatic,
        )
    }
}
