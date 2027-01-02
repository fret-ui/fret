use super::*;

impl Carousel {
    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let snaps = self.snaps(control);
        let page = snaps.page;
        let has_track = control.part(CAROUSEL_TRACK).is_some();
        let rotating = matches!(self.phase, CarouselPhase::Autoplay { .. });
        let dragging = matches!(self.phase, CarouselPhase::Dragging { .. });
        let settling = self.is_settling();
        let can_prev = snaps.destination(Move::Previous).is_some();
        let can_next = snaps.destination(Move::Next).is_some();
        let loop_active = self.effective_looping(control);
        let navigable = self.can_navigate(control);
        let mut root = Projection::default();
        root.attr_static("aria-roledescription", "carousel");
        root.attr_static("data-autoplay", if rotating { "running" } else { "paused" });
        root.attr_bool("data-dragging", dragging);
        root.attr_bool("data-can-prev", can_prev);
        root.attr_bool("data-can-next", can_next);
        root.attr_bool("data-loop", loop_active);
        root.attr_static("data-align", self.align.as_str());
        root.attr_bool("data-settling", settling);
        root.pseudo.set(P::DRAGGING, dragging);
        root.semantics.orientation = Some(self.orientation);
        projector.project(tree, &SPEC, control.root, None, root);
        let keys = if navigable {
            let mut keys = roving_keys(self.orientation);
            // Core claims keys before ancestor scrolling, so advertise each direction separately.
            keys.set(ControlKeys::PAGE_UP, can_prev);
            keys.set(ControlKeys::PAGE_DOWN, can_next);
            keys
        } else {
            ControlKeys::empty()
        };
        tree.set_control_keys(control.root, keys);
        let dragged_slide = self
            .swipe
            .filter(|swipe| swipe.track_mode)
            .and_then(|swipe| swipe.slide)
            .map(|occ| occ.node());
        let mut slide = 0;
        let mut dot = 0;
        let mut thumb = 0;
        let mut dot_fallback = None;
        let mut nav_fallback = None;
        let mut active_in_view_slides: SmallVec<[NodeId; 4]> = SmallVec::new();
        let mut hidden_focus_seats: SmallVec<[SeatId; 2]> = SmallVec::new();
        let mut disabled_nav_seats: SmallVec<[SeatId; 2]> = SmallVec::new();
        for part in &control.parts {
            let node = part.node;
            let part = part.owner.part;
            let mut projection = Projection::default();
            match part {
                SLIDE => {
                    let slide_index = slide;
                    let active = snaps.visible.contains(&slide_index);
                    slide += 1;
                    let in_view = if has_track && self.track.initialized {
                        self.track
                            .in_view
                            .get(slide_index)
                            .copied()
                            .unwrap_or(active)
                    } else {
                        active
                    };
                    if has_track {
                        tree.set_control_hidden(node, false);
                        let inert = !in_view && dragged_slide != Some(node);
                        if inert {
                            for (seat, focused) in tree.focused_seats() {
                                if within(tree, focused, node)
                                    && !hidden_focus_seats.contains(&seat)
                                {
                                    hidden_focus_seats.push(seat);
                                }
                            }
                        } else if active {
                            active_in_view_slides.push(node);
                        }
                        projection.semantics.inert = inert;
                    } else {
                        if !active {
                            for (seat, focused) in tree.focused_seats() {
                                if within(tree, focused, node)
                                    && !hidden_focus_seats.contains(&seat)
                                {
                                    hidden_focus_seats.push(seat);
                                }
                            }
                        }
                        tree.set_control_hidden(node, !active);
                    }
                    projection.active = active;
                    projection.attr_bool("data-in-view", in_view);
                    projection.attr_static("aria-roledescription", "slide");
                    projection.semantics.position_in_set = Some(slide);
                    if tree
                        .authored_semantics(node)
                        .and_then(|s| s.label.as_ref())
                        .is_none()
                    {
                        projection.semantics.label =
                            Some(smol_str::format_smolstr!("Slide {slide}"));
                    }
                }
                PREVIOUS | NEXT | DOT => {
                    let movement = match part {
                        PREVIOUS => Move::Previous,
                        NEXT => Move::Next,
                        _ => {
                            dot += 1;
                            Move::Page(dot)
                        }
                    };
                    let current = part == DOT && page == dot;
                    let enabled = current && navigable || snaps.destination(movement).is_some();
                    let hidden = part == DOT && dot > snaps.pages;
                    if hidden {
                        for (seat, focused) in tree.focused_seats() {
                            if within(tree, focused, node) && !hidden_focus_seats.contains(&seat) {
                                hidden_focus_seats.push(seat);
                            }
                        }
                    } else if !enabled && matches!(part, PREVIOUS | NEXT) {
                        for (seat, focused) in tree.focused_seats() {
                            if within(tree, focused, node) && !disabled_nav_seats.contains(&seat) {
                                disabled_nav_seats.push(seat);
                            }
                        }
                    }
                    tree.set_control_hidden(node, hidden);
                    activation(tree, node, FocusMode::All, keys);
                    projection.pseudo.set(P::DISABLED, !enabled);
                    if part == DOT {
                        projection.pseudo.set(P::SELECTED, current);
                        if tree.authored_semantics(node).is_none_or(|semantics| {
                            semantics.label.is_none()
                                && semantics.labelled_by_targets().next().is_none()
                        }) {
                            projection.semantics.label = Some(smol_str::format_smolstr!(
                                "{} {dot}",
                                self.page_prefix_str()
                            ));
                        }
                    }
                    if current {
                        let mut properties = fret_core::semantics::SemanticsProperties::default();
                        properties.current = Some(AriaCurrent::Page);
                        projection.semantics.properties = Some(std::sync::Arc::new(properties));
                        dot_fallback = Some(node);
                    } else if enabled && !hidden && matches!(part, PREVIOUS | NEXT) {
                        nav_fallback = Some(node);
                    }
                    projection.active = current;
                    projection.semantics.actions = activatable(enabled && !current);
                }
                CAROUSEL_THUMB => {
                    let thumb_index = thumb;
                    thumb += 1;
                    let target_page = snaps.thumb_page(thumb_index, self.per_page, self.per_move);
                    let current = if self.per_page == 1 {
                        page == thumb_index + 1
                    } else {
                        snaps.visible.contains(&thumb_index)
                    };
                    let enabled = navigable && target_page > 0;
                    tree.set_control_hidden(node, false);
                    activation(tree, node, FocusMode::All, keys);
                    projection.pseudo.set(P::DISABLED, !enabled);
                    projection.pseudo.set(P::SELECTED, current);
                    if tree.authored_semantics(node).is_none_or(|semantics| {
                        semantics.label.is_none()
                            && semantics.labelled_by_targets().next().is_none()
                    }) {
                        projection.semantics.label = Some(smol_str::format_smolstr!(
                            "{} {thumb}",
                            self.page_prefix_str()
                        ));
                    }
                    if current {
                        let mut properties = fret_core::semantics::SemanticsProperties::default();
                        properties.current = Some(AriaCurrent::Page);
                        projection.semantics.properties = Some(std::sync::Arc::new(properties));
                        if dot_fallback.is_none() {
                            dot_fallback = Some(node);
                        }
                    }
                    projection.active = current;
                    projection.semantics.actions = activatable(enabled && target_page != page);
                }
                AUTOPLAY_TOGGLE => {
                    let blocked_at_last = self.stop_on_last && self.autoplay_paused && !can_next;
                    let enabled = !self.autoplay.is_zero() && navigable && !blocked_at_last;
                    activation(tree, node, FocusMode::All, keys);
                    projection.pseudo.set(P::DISABLED, !enabled);
                    projection.pseudo.set(P::CHECKED, self.autoplay_paused);
                    projection.attr_static(
                        "data-autoplay",
                        if self.autoplay_paused {
                            "paused"
                        } else {
                            "playing"
                        },
                    );
                    projection.semantics.pressed = Some(self.autoplay_paused);
                    projection.semantics.actions = activatable(enabled);
                    if tree.authored_semantics(node).is_none_or(|semantics| {
                        semantics.label.is_none()
                            && semantics.labelled_by_targets().next().is_none()
                    }) {
                        projection.semantics.label = Some("Pause autoplay".into());
                    }
                }
                STATUS if self.live_status() => {
                    projection.semantics.live = Some(LiveRegion::Polite)
                }
                STATUS => {
                    projection.semantics.live = Some(LiveRegion::Off);
                    // A text role also avoids the implicit live region of an ARIA status.
                    const SILENT_STATUS: crate::ProjectionSpec =
                        project(Some(STATUS), Role::Text, P::empty(), &[]);
                    projector.project_rules(tree, node, &[SILENT_STATUS], Some(STATUS), projection);
                    continue;
                }
                _ => continue,
            }
            projector.project(tree, &SPEC, node, Some(part), projection);
        }
        if !hidden_focus_seats.is_empty() {
            let surface = tree.interaction_root(control.root);
            for seat in hidden_focus_seats {
                let slide_fallback = active_in_view_slides
                    .iter()
                    .find_map(|&slide_node| first_focusable_in(tree, surface, seat, slide_node));
                if let Some(target) = dot_fallback
                    .or(nav_fallback)
                    .or(slide_fallback)
                    .or(Some(control.root))
                {
                    let _ = tree.set_focus_for_seat(surface, seat, target);
                }
            }
        }
        if !disabled_nav_seats.is_empty()
            && let Some(target) = nav_fallback.or(dot_fallback)
        {
            let surface = tree.interaction_root(control.root);
            for seat in disabled_nav_seats {
                let _ = tree.set_focus_for_seat(surface, seat, target);
            }
        }
    }
}

fn first_focusable_in(
    tree: &UiTree,
    surface: NodeId,
    seat: SeatId,
    root: NodeId,
) -> Option<NodeId> {
    let matches = |node| {
        tree.focus_mode(node) != FocusMode::None
            && ControlAdmission::Routed(surface, seat).allows(tree, node, Interaction::Focus)
    };
    if matches(root) {
        return Some(root);
    }
    subtree::find_in_subtree(tree, root, |node| {
        if matches(node) {
            subtree::SubtreeVisit::Found(node)
        } else {
            subtree::SubtreeVisit::Descend
        }
    })
}
