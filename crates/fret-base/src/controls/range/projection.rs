use super::*;

impl Range {
    pub fn project(&self, projector: &ControlProjector, tree: &mut UiTree, control: &ControlState) {
        let root = control.root;
        let mut projection = self.projection(control, None, self.axis);
        match &self.model {
            Model::Bar(bar) => overflow_attrs(&mut projection, bar.current.overflow()),
            Model::Area(axes) => {
                projection.semantics.orientation = None;
                overflow_attrs(&mut projection, combined_edges(axes));
            }
            _ => {}
        }
        projector.project(tree, control.spec, root, None, projection);

        match &self.model {
            Model::Slider(slider) => {
                let Some(track) = control.part(TRACK) else {
                    return;
                };
                let values = slider.values(control.displayed_value());
                let reversed = self.reversed(tree, track);
                let bounds = track_content_bounds(tree, track);
                let visual_fraction = |value| {
                    let fraction = slider.domain.fraction(value);
                    if reversed { 1.0 - fraction } else { fraction }
                };
                self.project_part(
                    projector, tree, control, TRACK, track, self.axis, None, None,
                );
                let numeric_values = slider.values(&control.accepted);
                let mut centers = [None; 2];
                for (index, thumb) in slider.thumbs.iter().copied().enumerate() {
                    let numeric = slider.numeric(&numeric_values, index, |peer| {
                        let surface = tree.interaction_root(root);
                        ControlAdmission::Semantic(surface).allows(tree, thumb, Interaction::Edit)
                            && ControlAdmission::Semantic(surface).allows(
                                tree,
                                peer,
                                Interaction::Edit,
                            )
                    });
                    self.project_part(
                        projector,
                        tree,
                        control,
                        THUMB,
                        thumb,
                        self.axis,
                        Some(numeric),
                        None,
                    );
                    if let Some(rect) = bounds {
                        let center = place_thumb(
                            tree,
                            thumb,
                            self.axis,
                            rect,
                            visual_fraction(values[index]),
                            None,
                        );
                        if index == 0 {
                            centers[0] = center;
                        }
                        if index == slider.thumbs.len() - 1 {
                            centers[1] = center;
                        }
                    }
                }
                if let Some(fill) = control.part(FILL) {
                    self.project_part(projector, tree, control, FILL, fill, self.axis, None, None);
                    if let (Some(rect), [Some(first), Some(last)]) = (bounds, centers) {
                        let start = if values.len() == 1 {
                            let [start, extent] = segment(rect, self.axis);
                            if reversed { start + extent } else { start }
                        } else {
                            first
                        };
                        place_fill(tree, fill, self.axis, rect, [start, last]);
                    }
                }
            }
            Model::Split(split) => {
                for handle in split.handles() {
                    self.project_part(
                        projector,
                        tree,
                        control,
                        HANDLE,
                        handle,
                        self.axis,
                        split.numeric(handle, &control.accepted, self.step),
                        None,
                    );
                }
            }
            Model::Bar(bar) => {
                let viewport = control.part(VIEWPORT);
                if let Some(viewport) = viewport {
                    self.project_viewport(
                        projector,
                        tree,
                        control,
                        viewport,
                        bar.current.overflow(),
                    );
                }
                self.project_bar(
                    projector,
                    tree,
                    control,
                    BarParts {
                        axis: self.axis,
                        track: TRACK,
                        thumb: THUMB,
                    },
                    bar.current,
                    self.scroll_target(control)
                        .is_none()
                        .then(|| scalar(&control.accepted))
                        .flatten(),
                );
            }
            Model::Area(axes) => {
                if let Some(viewport) = control.part(VIEWPORT) {
                    let overflow = combined_edges(axes);
                    let focus = if overflow.contains(&true) {
                        FocusMode::All
                    } else {
                        FocusMode::None
                    };
                    tree.set_control_focus_mode(viewport, Some(focus));
                    self.project_viewport(projector, tree, control, viewport, overflow);
                }
                for (index, &axis) in AXES.iter().enumerate() {
                    self.project_bar(
                        projector,
                        tree,
                        control,
                        BarParts {
                            axis,
                            track: AREA_TRACKS[index],
                            thumb: AREA_THUMBS[index],
                        },
                        axes[index],
                        None,
                    );
                }
            }
        }
    }

    pub(super) fn project_viewport(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        viewport: NodeId,
        overflow: [bool; 2],
    ) {
        let mut projection = self.projection(control, Some(viewport), self.axis);
        projection.semantics.orientation = None;
        overflow_attrs(&mut projection, overflow);
        projector.project(tree, control.spec, viewport, Some(VIEWPORT), projection);
    }

    pub(super) fn reversed(&self, tree: &UiTree, track: NodeId) -> bool {
        track_reversed(self.axis, is_rtl(tree, track))
    }

    pub(super) fn projection(
        &self,
        control: &ControlState,
        part: Option<NodeId>,
        axis: Orientation,
    ) -> Projection {
        let mut projection = Projection {
            pseudo: control.projected_state(),
            active: self.drag.is_some_and(|drag| {
                matches!(drag.capture, RangeCapture::Editing)
                    && part.is_none_or(|part| part == drag.target())
            }),
            ..Default::default()
        };
        projection.semantics.orientation = Some(axis);
        projection
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Range parts project distinct numeric and scroll semantics"
    )]
    pub(super) fn project_part(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        role: PartId,
        part: NodeId,
        axis: Orientation,
        numeric: Option<SemanticsNumeric>,
        scroll: Option<Scroll>,
    ) {
        let mut projection = self.projection(control, Some(part), axis);
        let is_handle = matches!(role, THUMB | HANDLE) || AREA_THUMBS.contains(&role);
        let adjustable =
            control.writable() && numeric.is_some_and(|numeric| numeric.min() < numeric.max());
        projection.semantics.numeric = numeric;
        let slider = matches!(self.model, Model::Slider(_));
        if adjustable
            && (!slider
                || ControlAdmission::Semantic(tree.interaction_root(control.root)).allows(
                    tree,
                    part,
                    Interaction::Edit,
                ))
        {
            projection.semantics.actions = NUMERIC_ACTIONS;
        }
        let mut controlled = None;
        let keys = match &self.model {
            Model::Slider(_) => {
                ControlKeys::HORIZONTAL
                    | ControlKeys::VERTICAL
                    | ControlKeys::EDGES
                    | ControlKeys::PAGE
            }
            Model::Split(split) => {
                projection.semantics.orientation = Some(AXES[1 - axis_index(axis)]);
                controlled = split.controlled_pane(part);
                project_cursor(tree, part, axis, adjustable);
                keys_for_axis(axis) | ControlKeys::EDGES | ControlKeys::ENTER
            }
            Model::Bar(_) | Model::Area(_) => {
                controlled = self.scroll_target(control);
                keys_for_axis(axis) | ControlKeys::EDGES | ControlKeys::PAGE | ControlKeys::SPACE
            }
        };
        if let Some(scroll) = scroll {
            overflow_attrs(&mut projection, scroll.overflow());
        }
        if is_handle {
            let focusable = match &self.model {
                Model::Slider(slider) => slider.domain.min < slider.domain.max,
                _ => numeric.is_some_and(|numeric| numeric.min() < numeric.max()),
            };
            let focus = if focusable {
                FocusMode::All
            } else {
                FocusMode::None
            };
            tree.set_control_focus_mode(part, Some(focus));
            tree.set_control_activation(part, focus != FocusMode::None);
            tree.set_control_keys(
                part,
                if adjustable {
                    keys
                } else {
                    ControlKeys::empty()
                },
            );
        }
        if slider && matches!(role, THUMB | TRACK) {
            tree.set_strict_pointer_tap(part, true);
        }
        let touch_drag = !slider && (adjustable || role == TRACK || AREA_TRACKS.contains(&role));
        tree.set_touch_drag(part, control.writable() && touch_drag);
        projector.project_with_single_control(
            tree,
            control.spec,
            part,
            Some(role),
            projection,
            controlled,
        );
    }

    pub(super) fn project_bar(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        parts: BarParts,
        scroll: Scroll,
        accepted: Option<f64>,
    ) {
        let axis = parts.axis;
        let track = control.part(parts.track);
        let thumb = control.part(parts.thumb);
        let viewport = control.part(VIEWPORT);
        let visible = viewport.is_none() || scroll.limit != 0.0;
        if let Some(track) = track {
            tree.set_control_hidden(track, !visible);
            self.project_part(
                projector,
                tree,
                control,
                parts.track,
                track,
                axis,
                None,
                Some(scroll),
            );
        }
        if let Some(thumb) = thumb {
            tree.set_control_hidden(thumb, !visible);
            let numeric = scroll
                .domain(self.step)
                .numeric(accepted.unwrap_or(scroll.offset));
            self.project_part(
                projector,
                tree,
                control,
                parts.thumb,
                thumb,
                axis,
                Some(numeric),
                Some(scroll),
            );
        }

        let bounds = if let Some(viewport) = viewport {
            let bar = track.or(thumb);
            bar.and_then(|bar| self.viewport_track(tree, control, viewport, bar, axis))
        } else {
            track.and_then(|track| track_content_bounds(tree, track))
        };
        if let Some(rect) = bounds {
            if let Some(track) = track.filter(|_| viewport.is_some() && visible) {
                set_bounds(tree, track, rect);
            }
            if let Some(thumb) = thumb.filter(|_| visible) {
                let thumb_track = if viewport.is_some() {
                    track
                        .and_then(|track| track_content_bounds(tree, track))
                        .unwrap_or(rect)
                } else {
                    rect
                };
                let fraction = scroll.domain(self.step).fraction(scroll.offset);
                let _ = place_thumb(
                    tree,
                    thumb,
                    axis,
                    thumb_track,
                    fraction,
                    Some((scroll.visible(), self.min_thumb)),
                );
            }
        }
    }
}
