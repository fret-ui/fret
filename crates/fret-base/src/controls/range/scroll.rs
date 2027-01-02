use super::*;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Scroll {
    pub(super) offset: f64,
    pub(super) limit: f64,
    pub(super) page: f64,
}

impl Scroll {
    pub(super) fn from_viewport(tree: &UiTree, viewport: NodeId, axis: Orientation) -> Self {
        let Some(rect) = tree.scroll_viewport_rect(viewport) else {
            return Self::default();
        };
        let index = axis_index(axis);
        Self {
            offset: tree.scroll_offset_f64(viewport)[index],
            limit: f64::from(tree.scroll_limit(viewport)[index]),
            page: f64::from(segment(rect, axis)[1]),
        }
    }

    pub(super) fn domain(self, step: f64) -> Domain {
        Domain {
            min: self.limit.min(0.0),
            max: self.limit.max(0.0),
            step,
        }
    }

    pub(super) fn visible(self) -> f64 {
        let content = self.page + self.limit.abs();
        if content > 0.0 {
            self.page / content
        } else {
            1.0
        }
    }

    pub(super) fn overflow(self) -> [bool; 2] {
        let offset = self.offset.clamp(self.limit.min(0.0), self.limit.max(0.0));
        [offset != 0.0, offset != self.limit]
    }
}

#[derive(Debug, Default)]
pub(super) struct ScrollBar {
    pub(super) virtual_metrics: Scroll,
    pub(super) portal_viewport: Option<NodeId>,
    pub(super) has_metrics: bool,
    pub(super) current: Scroll,
}

#[derive(Debug)]
pub(super) struct ScrollOverlay {
    pub(super) visibility: Visibility,
    pub(super) env_high_contrast: bool,
    pub(super) last_high_contrast: bool,
    pub(super) held: [bool; 2],
    pub(super) idle: [Duration; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Visibility {
    Always,
    Hover,
    Scrolling,
    Never,
}

impl ScrollOverlay {
    pub(super) fn high_contrast(&self, tree: &UiTree, root: NodeId) -> bool {
        tree.theme_high_contrast(root) || self.env_high_contrast
    }

    pub(crate) fn contrast_changed(&mut self, tree: &UiTree, root: NodeId) -> bool {
        let high_contrast = self.high_contrast(tree, root);
        let changed = self.last_high_contrast != high_contrast;
        self.last_high_contrast = high_contrast;
        changed
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Scroll overlay projection receives both tracked parts and their axis metrics"
    )]
    pub(super) fn project(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        index: usize,
        [track, thumb]: [Option<NodeId>; 2],
        scroll: Scroll,
        moved: bool,
        dragging: bool,
    ) {
        let high_contrast = self.high_contrast(tree, root);
        self.last_high_contrast = high_contrast;
        if track.is_none() && thumb.is_none() {
            self.observe(index, Scroll::default(), false, false);
            return;
        }
        if self.visibility == Visibility::Never {
            self.held[index] = false;
            self.idle[index] = SCROLL_HIDDEN;
            let separate_thumb =
                thumb.filter(|&node| track.is_none() || tree.parent(node) != track);
            for bar in track.into_iter().chain(separate_thumb) {
                project_scroll_opacity(tree, bar, 0.0);
            }
            return;
        }
        let held = high_contrast
            || match self.visibility {
                Visibility::Always => true,
                Visibility::Hover => tree.pseudo_state(root).contains(P::HOVERED),
                Visibility::Scrolling => track
                    .into_iter()
                    .chain(thumb)
                    .any(|node| tree.pseudo_state(node).contains(P::HOVERED)),
                Visibility::Never => false,
            }
            || thumb.is_some_and(|node| tree.pseudo_state(node).contains(P::FOCUS_VISIBLE))
            || dragging;
        self.observe(index, scroll, moved, held);
        let opacity = self.opacity(index, tree.reduced_motion());
        // Nested thumbs inherit opacity from their tracks.
        let separate_thumb = thumb.filter(|&node| track.is_none() || tree.parent(node) != track);
        for bar in track.into_iter().chain(separate_thumb) {
            project_scroll_opacity(tree, bar, opacity);
        }
    }

    pub(super) fn observe(&mut self, index: usize, scroll: Scroll, moved: bool, held: bool) {
        self.idle[index] = if scroll.limit == 0.0 {
            SCROLL_HIDDEN
        } else if held || self.held[index] || moved {
            Duration::ZERO
        } else {
            self.idle[index]
        };
        self.held[index] = held && scroll.limit != 0.0;
    }

    pub(super) fn opacity(&self, index: usize, reduced_motion: bool) -> f32 {
        if self.held[index] || self.idle[index] < SCROLL_IDLE {
            1.0
        } else if reduced_motion {
            0.0
        } else {
            SCROLL_HIDDEN.saturating_sub(self.idle[index]).as_secs_f32() / SCROLL_FADE.as_secs_f32()
        }
    }

    pub(super) fn fading(&self, reduced_motion: bool) -> bool {
        let end = if reduced_motion {
            SCROLL_IDLE
        } else {
            SCROLL_HIDDEN
        };
        (0..2).any(|index| !self.held[index] && self.idle[index] < end)
    }
}

#[derive(Clone, Copy)]
pub(super) struct BarParts {
    pub(super) axis: Orientation,
    pub(super) track: PartId,
    pub(super) thumb: PartId,
}

pub(super) fn keys_for_axis(axis: Orientation) -> ControlKeys {
    match axis {
        Orientation::Horizontal => ControlKeys::HORIZONTAL,
        Orientation::Vertical => ControlKeys::VERTICAL,
    }
}

pub(super) fn thumb_travel(tree: &UiTree, target: Target, track: Rect) -> Option<(f64, f64)> {
    let [start, extent] = segment(track, target.axis);
    let [_, length] = segment(tree.bounds(target.node)?, target.axis);
    Some((
        f64::from(start) + f64::from(length) * 0.5,
        f64::from(extent - length),
    ))
}

pub(super) fn overflow_attrs(projection: &mut Projection, [start, end]: [bool; 2]) {
    if start {
        projection.attr_static("data-overflow-start", "true");
    }
    if end {
        projection.attr_static("data-overflow-end", "true");
    }
}

pub(super) fn combined_edges(scrolls: &[Scroll; 2]) -> [bool; 2] {
    let [horizontal, vertical] = scrolls.map(Scroll::overflow);
    [horizontal[0] || vertical[0], horizontal[1] || vertical[1]]
}

pub(super) fn prepare_scroll_parts(
    tree: &mut UiTree,
    viewport: Option<NodeId>,
    track: Option<NodeId>,
    thumb: Option<NodeId>,
) {
    for bar in track.into_iter().chain(thumb) {
        if viewport.is_some() || Some(bar) == thumb {
            absolute(tree, bar);
        }
        tree.set_wheel_scroll_target(bar, viewport);
    }
}

pub(super) fn project_scroll_opacity(tree: &mut UiTree, node: NodeId, opacity: f32) {
    let filter = if opacity > 0.0 {
        PointerFilter::Pass
    } else {
        PointerFilter::IgnoreTree
    };
    if tree
        .style(node)
        .is_some_and(|style| style.opacity != opacity || style.pointer_filter != filter)
    {
        let _ = tree.node_mut(node).and_then(|mut node| {
            node.edit_style(|style| {
                style.opacity = opacity;
                style.pointer_filter = filter;
            })
        });
    }
}

pub(super) fn absolute(tree: &mut UiTree, node: NodeId) {
    if tree
        .style(node)
        .is_some_and(|style| style.position != Position::Absolute)
    {
        let _ = tree
            .node_mut(node)
            .and_then(|mut node| node.edit_style(|style| style.position = Position::Absolute));
    }
}

#[cfg(test)]
#[test]
fn track_uses_the_viewport_box_through_contents_and_fill_retains_local_height_offset() {
    use fret_core::{
        NodeKind, NodeStyle,
        layout::{DisplayMode, LayoutPass, Overflow, ViewportMetrics},
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let wrapper = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.display_mode = DisplayMode::Contents),
        )
        .unwrap();
    let viewport = tree
        .spawn_child(
            wrapper,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.overflow_y = Overflow::Scroll),
        )
        .unwrap();
    let bar = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 300.0])));
    set_bounds(&mut tree, root, Rect::new(0.0, 0.0, 400.0, 300.0));
    set_bounds(&mut tree, viewport, Rect::new(20.0, 0.123, 120.0, 90.0));
    set_bounds(&mut tree, bar, Rect::new(0.0, 0.123, 8.0, 4.0));
    let before = tree.local_bounds(bar).unwrap();
    set_bounds(&mut tree, root, Rect::new(40.0, 20_000.0, 400.0, 300.0));
    let track = area_track_bounds(&tree, viewport, bar, Orientation::Vertical).unwrap();
    let port = tree.bounds(viewport).unwrap();
    assert_eq!(
        track,
        Rect::new(port.x + port.width - 8.0, port.y, 8.0, port.height)
    );
    place_fill(&mut tree, bar, Orientation::Horizontal, track, [52.0, 80.0]);
    assert_eq!(
        tree.local_bounds(bar),
        Some(Rect::new(12.0, before.y, 28.0, 4.0))
    );
}

#[cfg(test)]
#[test]
fn scroll_area_reset_key_resets_viewport_offset_only_when_key_changes() {
    use fret_core::{
        NodeKind, NodeStyle,
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::{DataStore, parse_blueprint, patch::MountOptions};

    const SOURCE: &str = r#"
@fret(1)
extern active_tab: RowKey? = "nav.tab"
extern tick: Int = "ui.tick"
export component App() {
    col(w: 240px, h: 120px) {
        text(f"{tick}")
        scroll_area &area(key: "area", w: 200px, h: 100px) {
            scroll_view &viewport(
                key: active_tab != null ? f"scroll_area_viewport:{active_tab ?? 0u64}" : "scroll_area_viewport",
                axis: .both,
                w: 200px,
                h: 100px,
            ) @wire(headless::ScrollArea::Viewport) as export part viewport {
                frame(w: 500px, h: 500px)
            }
        }
    }
}
"#;
    let blueprint = parse_blueprint(SOURCE).expect("parse scroll_reset_key");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let tab_path = store.path("nav.tab");
    let tick_path = store.path("ui.tick");
    assert!(store.set(tab_path, UiValue::U64(1)));
    assert!(store.set(tick_path, UiValue::I64(0)));

    let mut controls = BaseRuntime::default();
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            blueprint,
            "App",
            MountOptions::default(),
        )
        .expect("mount ScrollArea");
    let viewport = mount.named_node("viewport").expect("viewport node");
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 120.0])));
    controls.sync_range_layout(&mut tree);

    // Scroll away from origin.
    assert!(tree.set_scroll_offset(viewport, [40.0, 90.0]));
    assert_eq!(tree.scroll_offset(viewport), [40.0, 90.0]);

    // Unrelated re-render with unchanged reset_key preserves scroll offset.
    assert!(store.set(tick_path, UiValue::I64(1)));
    controls
        .flush(&mut tree, &mut store, &mut mount)
        .expect("flush with unchanged reset_key");
    assert_eq!(tree.scroll_offset(viewport), [40.0, 90.0]);

    // Changing reset_key resets scroll offset back to [0.0, 0.0].
    assert!(store.set(tab_path, UiValue::U64(2)));
    controls
        .flush(&mut tree, &mut store, &mut mount)
        .expect("flush with changed reset_key");
    assert_eq!(tree.scroll_offset(viewport), [0.0, 0.0]);

    // Scroll again, then ensure another unchanged commit keeps the new scroll offset.
    assert!(tree.set_scroll_offset(viewport, [15.0, 55.0]));
    assert!(store.set(tick_path, UiValue::I64(2)));
    controls
        .flush(&mut tree, &mut store, &mut mount)
        .expect("second unchanged flush");
    assert_eq!(tree.scroll_offset(viewport), [15.0, 55.0]);

    // Transitioning reset_key back to null also triggers a reset.
    assert!(store.set(tab_path, UiValue::Null));
    controls
        .flush(&mut tree, &mut store, &mut mount)
        .expect("flush reset_key to null");
    assert_eq!(tree.scroll_offset(viewport), [0.0, 0.0]);

    // Smoke-check helper imports remain clean.
    let _ = (NodeKind::Box, NodeStyle::default());
}

pub(super) fn area_track_bounds(
    tree: &UiTree,
    viewport_node: NodeId,
    bar: NodeId,
    axis: Orientation,
) -> Option<Rect> {
    let viewport = tree
        .parent_affine(viewport_node, None)?
        .bounds(tree.scroll_viewport_rect(viewport_node)?);
    let cross = AXES[1 - axis_index(axis)];
    let [start, extent] = segment(viewport, cross);
    let style = tree.style(bar)?;
    let length = authored_axis_length(&style, cross);
    let measured = tree.bounds(bar).map_or(0.0, |rect| segment(rect, cross)[1]);
    let thickness = length
        .resolve_px_or_percent(extent)
        .unwrap_or(measured)
        .clamp(0.0, extent.max(0.0));
    let side = if axis == Orientation::Vertical && is_rtl(tree, viewport_node) {
        start
    } else {
        start + extent - thickness
    };
    Some(with_segment(viewport, cross, side, thickness))
}

pub(super) fn place_thumb(
    tree: &mut UiTree,
    thumb: NodeId,
    axis: Orientation,
    track: Rect,
    fraction: f64,
    visible: Option<(f64, f64)>,
) -> Option<f32> {
    let [start, extent] = segment(track, axis);
    let mut rect = tree.bounds(thumb)?;
    let length = visible.map_or_else(
        || segment(rect, axis)[1],
        |(visible, minimum)| {
            (f64::from(extent) * visible)
                .max(minimum)
                .min(f64::from(extent)) as f32
        },
    );
    let cross = AXES[1 - axis_index(axis)];
    let [cross_start, cross_extent] = segment(track, cross);
    let mut width = segment(rect, cross)[1];
    if width <= 0.0
        && let Some(style) = tree.style(thumb)
    {
        let authored = authored_axis_length(&style, cross);
        width = authored
            .resolve_px_or_percent(cross_extent)
            .unwrap_or(cross_extent);
    }
    rect = with_segment(
        rect,
        cross,
        cross_start + (cross_extent - width) * 0.5,
        width,
    );
    let start = start + (extent - length).max(0.0) * fraction as f32;
    set_bounds(tree, thumb, with_segment(rect, axis, start, length));
    Some(start + length * 0.5)
}

pub(super) fn authored_axis_length(style: &fret_core::NodeStyle, axis: Orientation) -> Length {
    let (slot, length) = match axis {
        Orientation::Horizontal => (style.w, style.width),
        Orientation::Vertical => (style.h, style.height),
    };
    match slot {
        Some(AxisSizing::Length(length)) => length,
        Some(_) => Length::Auto,
        None => length,
    }
}

pub(super) fn track_content_bounds(tree: &UiTree, track: NodeId) -> Option<Rect> {
    tree.layout_box_model(track)
        .map(|model| model.content())
        .or_else(|| tree.bounds(track))
}

pub(super) fn place_fill(
    tree: &mut UiTree,
    fill: NodeId,
    axis: Orientation,
    track: Rect,
    [first, last]: [f32; 2],
) {
    let start = first.min(last);
    let extent = (last - first).abs();
    let cross = AXES[1 - axis_index(axis)];
    if tree
        .local_bounds(fill)
        .is_some_and(|rect| segment(rect, cross)[1] > 0.0)
    {
        use fret_core::layout::LayoutAxis;
        let axis = if axis == Orientation::Horizontal {
            LayoutAxis::X
        } else {
            LayoutAxis::Y
        };
        let _ = tree
            .node_mut(fill)
            .and_then(|mut node| node.set_bounds_on_axis(axis, start, extent));
    } else {
        set_bounds(tree, fill, with_segment(track, axis, start, extent));
    }
}

pub(super) fn set_bounds(tree: &mut UiTree, node: NodeId, rect: Rect) {
    let _ = tree
        .node_mut(node)
        .and_then(|mut node| node.set_bounds(rect));
}

impl BaseRuntime {
    pub(in crate::runtime) fn sync_range_parts(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        mount: &fret_data::runtime::MountedBundle,
        store: &DataStore,
    ) {
        let control = &mut self.controls[id];
        if let Some(empty) = control.part(PartId("empty"))
            && let Some(viewport) = control.part(VIEWPORT)
        {
            let visible = mount
                .virtual_viewport_snapshot(viewport)
                .is_some_and(|snapshot| snapshot.row_count() == 0);
            tree.set_control_hidden(empty, !visible);
        }
        let bindings = match &control.behavior {
            Behavior::Range(range) if let Model::Split(split) = &range.model => {
                Some(split.bindings(tree, control.root, &control.parts, |node| {
                    control.part_key(node)
                }))
            }
            _ => None,
        };
        let Behavior::Range(range) = &mut control.behavior else {
            return;
        };
        if let Model::Slider(slider) = &mut range.model {
            slider.thumbs.clear();
            slider.thumbs.extend(
                control
                    .parts
                    .iter()
                    .filter(|binding| binding.owner.part == THUMB)
                    .map(|binding| binding.node),
            );
            slider
                .thumbs
                .sort_by_cached_key(|&node| authored_order(tree, control.root, node));
        } else if let Model::Split(split) = &mut range.model
            && let Some(bindings) = bindings
        {
            tree.watch_theme_contrast(control.root, false);
            split.bind(tree, bindings);
            range.sync_reveal_contrast(tree, store, control.root);
        } else if matches!(range.model, Model::Bar(_) | Model::Area(_)) {
            tree.watch_theme_contrast(control.root, false);
            range.sync_reveal_contrast(tree, store, control.root);
        }
    }

    pub(in crate::runtime) fn sync_range(&mut self, tree: &mut UiTree, id: ControlId) {
        if let Some(control) = self.controls.get(id)
            && let Behavior::Range(range) = &control.behavior
            && let Some(drag) = range.drag
            && (range.scroll_reset_key_changed(tree, control.root, control.part(VIEWPORT))
                || !drag.lease.is_live(tree)
                || matches!(&range.model, Model::Split(split) if !split.valid_drag(tree, drag.target(), drag.split_revision))
                || (drag.viewport.is_some()
                    || range.target(control, drag.target()).is_none_or(|target| {
                        target.axis != drag.axis || range.track(control, target) != Some(drag.track)
                    }))
                    && self
                        .captured_range_target(tree, drag.lease.contact())
                        .is_none())
        {
            self.cancel_edit(tree, id, false, fret_core::ChangeReason::CaptureLost);
        }
        let control = &mut self.controls[id];
        let Behavior::Range(range) = &mut control.behavior else {
            return;
        };
        if let Model::Split(split) = &mut range.model {
            split.observe(
                control.value_state.generation,
                &control.value_state.accepted,
                range.step,
            );
        }
        let value = control.value_state.controlled_value();
        let value = value.draft.unwrap_or(value.accepted);
        range.sync(tree, control.root, &control.parts, value);
        if range
            .overlay
            .as_ref()
            .is_some_and(|overlay| overlay.fading(tree.reduced_motion()))
            || matches!(&range.model, Model::Split(split) if split.moving())
        {
            if self.timed.insert(tree, id, control.root) {
                tree.request_anim_frame(control.root);
            } else {
                if let Some(overlay) = &mut range.overlay {
                    overlay.idle.fill(SCROLL_HIDDEN);
                }
                if let Model::Split(split) = &mut range.model {
                    split.advance(Duration::MAX);
                }
                range.sync(tree, control.root, &control.parts, value);
            }
        } else {
            self.timed.remove(&id);
        }
    }

    pub(in crate::runtime) fn advance_range(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        elapsed: Duration,
    ) {
        if let Behavior::Range(range) = &mut self.controls[id].behavior {
            if let Some(overlay) = &mut range.overlay {
                for idle in &mut overlay.idle {
                    *idle = idle.saturating_add(elapsed).min(SCROLL_HIDDEN);
                }
            } else if let Model::Split(split) = &mut range.model {
                split.advance(elapsed);
            }
            self.project(tree, id);
        }
    }

    /// Synchronizes the range parts after the presenter lays out or scrolls the surface.
    pub fn sync_range_layout(&mut self, tree: &mut UiTree) {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return;
        }
        tree.with_layout_feedback(|tree| {
            for index in 0..self.index.ranges.len() {
                let id = self.index.ranges[index];
                let control = &mut self.controls[id];
                let root = control.root;
                if tree.kind(root).is_none() {
                    continue;
                }
                if let Behavior::Range(range) = &mut control.behavior
                    && let Model::Split(split) = &mut range.model
                    && !split.measure(tree, root, range.axis)
                {
                    continue;
                }
                self.project(tree, id);
            }
        });
    }

    pub(super) fn sync_routed_scrollbars(&mut self, input: &mut RoutedInput<'_>) {
        let moving = matches!(input.event, InputEvent::PointerMove { .. });
        let mut ancestor = input.target;
        while let Some(node) = ancestor {
            if let Some(id) = self.control(node)
                && let Behavior::Range(range) = &self.controls[id].behavior
                && if moving {
                    range.overlay.is_some()
                } else {
                    range.scroll_target(&self.controls[id]).is_some()
                }
            {
                self.project(input.tree, id);
            }
            ancestor = input.tree.parent(node);
        }
    }
}

pub(super) fn axis_index(axis: Orientation) -> usize {
    usize::from(axis == Orientation::Vertical)
}

pub(super) fn segment(rect: Rect, axis: Orientation) -> [f32; 2] {
    match axis {
        Orientation::Horizontal => [rect.x, rect.width],
        Orientation::Vertical => [rect.y, rect.height],
    }
}

pub(super) fn with_segment(rect: Rect, axis: Orientation, origin: f32, length: f32) -> Rect {
    match axis {
        Orientation::Horizontal => Rect::new(origin, rect.y, length, rect.height),
        Orientation::Vertical => Rect::new(rect.x, origin, rect.width, length),
    }
}
