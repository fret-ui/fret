use std::ops::Range;

use fret_core::{
    InputEvent, InputResponse, NodeId, NodeKind, NodeStyle, OccupantId, PointerButton,
    PointerFilter, PointerId, UiTree,
    input::{
        PointerLease, PointerRoute, SlopDragLease,
        edge_scroll::{DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED, edge_scroll_velocity},
    },
    layout::{Overflow, OverscrollBehavior},
};

use crate::{Grid, GridRect, RowKey, interaction::set_slot_geometry};

const NATIVE_SCROLL_SPAN: f64 = 65_536.0;

#[derive(Debug)]
pub(super) struct MarqueeDrag {
    owner: OccupantId,
    scope: Option<u64>,
    start: [f64; 2],
    point: [f32; 2],
    additive: bool,
    capture: MarqueeCapture,
    bands: Option<[Range<usize>; 2]>,
    first: Option<RowKey>,
}

#[derive(Debug)]
enum MarqueeCapture {
    Armed(SlopDragLease),
    Active(MarqueeScroll),
}

#[derive(Debug)]
struct MarqueeScroll {
    lease: PointerLease,
    offset: Option<[f64; 2]>,
    time: f64,
}

impl MarqueeDrag {
    fn lease(&self) -> PointerLease {
        match &self.capture {
            MarqueeCapture::Armed(drag) => drag.pointer_lease(),
            MarqueeCapture::Active(scroll) => scroll.lease,
        }
    }

    fn is_active(&self) -> bool {
        matches!(self.capture, MarqueeCapture::Active(_))
    }

    fn is_live(&self, tree: &UiTree) -> bool {
        self.owner.is_live_in(tree) && self.lease().is_live(tree)
    }
}

impl Grid {
    pub(super) fn route_marquee(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> Option<bool> {
        let device = response.pointer_device;
        let surface = tree.interaction_root(parent);
        let route = PointerRoute::from_response(surface, event, response);
        if let InputEvent::PointerDown {
            id,
            point,
            button: PointerButton::Primary,
        } = *event
        {
            if self.marquee_drag.as_ref().is_some_and(|drag| {
                !drag.is_live(tree) || drag.is_active() && !drag.lease().has_capture(tree)
            }) {
                self.reset_marquee_drag(tree);
                self.publish_selection(tree, parent);
            }
            if self.marquee_drag.is_none()
                && !route.is_cleanup_only()
                && !matches!(id, PointerId::Touch(_))
                && response.target.is_some_and(|target| {
                    !tree.is_text_editing(target)
                        && std::iter::successors(Some(target), |&node| tree.parent(node))
                            .any(|node| node == parent)
                })
                && let Some(lease) = PointerLease::new(tree, route, parent)
                && let Some(start) = self.marquee_point(tree, parent, point)
            {
                let modifiers = tree
                    .pointer_press_modifiers_for_device(device, id)
                    .unwrap_or_else(|| tree.input_modifiers_for_seat(surface, response.seat));
                self.marquee_drag = Some(MarqueeDrag {
                    owner: lease.owner(),
                    scope: self.selection_scope(),
                    start,
                    point,
                    additive: modifiers.ctrl || modifiers.meta || modifiers.shift,
                    capture: MarqueeCapture::Armed(SlopDragLease::new(tree, lease, point)),
                    bands: None,
                    first: None,
                });
            }
            return None;
        }
        let mut drag = self.marquee_drag.take()?;
        let active = drag.is_active();
        let lease = drag.lease();
        if lease.is_stale_termination(tree, route) {
            self.marquee_drag = Some(drag);
            return Some(false);
        }
        let owns_pointer = lease.matches_input(route);
        let released = owns_pointer
            && matches!(event, InputEvent::PointerUp { button, .. } if *button == lease.button());
        let cancel = !drag.is_live(tree)
            || drag.owner.node() != parent
            || drag.scope != self.selection_scope()
            || lease.matches_cancel(route)
            || active && !released && !lease.has_capture(tree);
        if cancel {
            self.release_marquee(tree, drag);
            if active {
                response.consumed = true;
                return Some(true);
            }
            return None;
        }
        match *event {
            InputEvent::PointerMove { id, point, .. }
                if owns_pointer && !route.is_cleanup_only() =>
            {
                if let MarqueeCapture::Armed(pending) = &mut drag.capture {
                    if !pending.update(tree, route) {
                        if pending.is_armed() {
                            self.marquee_drag = Some(drag);
                        }
                        return None;
                    }
                    let Some(scroll) = self.capture_marquee(tree, pending.pointer_lease()) else {
                        pending.end(tree);
                        return None;
                    };
                    drag.capture = MarqueeCapture::Active(scroll);
                    self.take_selection_press(device, id);
                }
                drag.point = point;
                self.update_marquee(tree, &mut drag);
                self.marquee_drag = Some(drag);
            }
            InputEvent::PointerUp { point, .. } if released => {
                if !active {
                    return None;
                }
                if lease.accepts_release(
                    route,
                    response.released_pointer_capture(),
                    lease.owner().node(),
                ) && tree
                    .pointer_capture_for_device(lease.device(), lease.pointer())
                    .is_none()
                {
                    self.read_marquee_scroll(tree, &mut drag);
                    if let Some(end) = self.marquee_point(tree, parent, point) {
                        self.commit_marquee(
                            Some(tree),
                            lease.seat(),
                            drag.start,
                            end,
                            drag.additive,
                        );
                    }
                }
                self.release_marquee(tree, drag);
            }
            _ => {
                self.marquee_drag = Some(drag);
                return None;
            }
        }
        response.consumed = true;
        Some(true)
    }

    fn capture_marquee(&self, tree: &mut UiTree, mut lease: PointerLease) -> Option<MarqueeScroll> {
        // The scroll node gives Core an ordinary capture and scroll range while grid slots
        // remain positioned against the f64 virtual offset (including sticky headers).
        let Ok(node) = tree.spawn_child(
            lease.owner().node(),
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.overflow_x = Overflow::Scroll;
                style.overflow_y = Overflow::Scroll;
                style.overscroll_behavior = OverscrollBehavior::Contain;
                style.pointer_filter = PointerFilter::IgnoreSelf;
            }),
        ) else {
            return None;
        };
        let Ok(content) = tree.spawn_child(
            node,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.pointer_filter = PointerFilter::IgnoreTree),
        ) else {
            let _ = tree.remove_subtree(node);
            return None;
        };
        let [width, height] = self.viewport;
        let [content_width, content_height] = self.content_size();
        if set_slot_geometry(
            tree,
            node,
            GridRect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
        )
        .is_err()
            || set_slot_geometry(
                tree,
                content,
                GridRect {
                    width: content_width.min(width + NATIVE_SCROLL_SPAN),
                    height: content_height.min(height + NATIVE_SCROLL_SPAN),
                    x: 0.0,
                    y: 0.0,
                },
            )
            .is_err()
            || !lease.transfer_capture(tree, node)
        {
            let _ = tree.remove_subtree(node);
            return None;
        }
        Some(MarqueeScroll {
            lease,
            offset: None,
            time: tree.input_time(),
        })
    }

    pub(super) fn refresh_marquee(&mut self, tree: &mut UiTree) {
        let Some(mut drag) = self.marquee_drag.take() else {
            return;
        };
        if !drag.is_live(tree)
            || drag.scope != self.selection_scope()
            || drag.is_active() && !drag.lease().has_capture(tree)
        {
            self.release_marquee(tree, drag);
            return;
        }
        if drag.is_active() {
            self.update_marquee(tree, &mut drag);
        }
        self.marquee_drag = Some(drag);
    }

    fn read_marquee_scroll(&mut self, tree: &mut UiTree, drag: &mut MarqueeDrag) {
        let MarqueeCapture::Active(scroll) = &mut drag.capture else {
            return;
        };
        let node = scroll.lease.owner().node();
        let Some(view) = tree.scroll_viewport_rect(node) else {
            tree.request_anim_frame(drag.owner.node());
            return;
        };
        let offset = tree.scroll_offset(node).map(f64::from);
        let Some(previous) = scroll.offset else {
            self.align_marquee_scroll(tree, scroll);
            scroll.time = tree.input_time();
            tree.request_anim_frame(drag.owner.node());
            return;
        };
        let core_next =
            std::array::from_fn(|axis| self.scroll[axis] + (offset[axis] - previous[axis]));
        let mut next = core_next;
        scroll.offset = Some(offset);
        let now = tree.input_time();
        let elapsed = (now - scroll.time).max(0.0);
        scroll.time = now;
        let extent = [f64::from(view.width), f64::from(view.height)];
        if let Some(point) = viewport_point(tree, drag.owner.node(), drag.point)
            && (0..2).any(|axis| {
                point[axis] < -DEFAULT_EDGE_ZONE || point[axis] > extent[axis] + DEFAULT_EDGE_ZONE
            })
        {
            // Core uses a bounded hit corridor for pointer captures. Continue the
            // marquee outside that corridor with the same injected frame clock.
            let speed = std::array::from_fn::<_, 2, _>(|axis| {
                edge_scroll_velocity(
                    point[axis],
                    extent[axis],
                    DEFAULT_EDGE_ZONE,
                    DEFAULT_MAX_SPEED,
                )
            });
            for axis in 0..2 {
                next[axis] += speed[axis] * elapsed;
            }
            let limits = self.scroll_limits();
            if (0..2).any(|axis| {
                (speed[axis] < 0.0 && next[axis] > 0.0)
                    || (speed[axis] > 0.0 && next[axis] < limits[axis])
            }) {
                tree.request_anim_frame(drag.owner.node());
            }
        }
        self.scroll_to(next);
        // A short native range preserves subpixel steps even at large logical offsets.
        // Rebase if an edge of that range would interrupt an otherwise movable marquee.
        let limits = self.scroll_limits();
        let native = tree.scroll_limit(node).map(f64::from);
        if self.scroll != core_next
            || (0..2).any(|axis| {
                (offset[axis] == 0.0 && self.scroll[axis] > 0.0)
                    || (offset[axis] == native[axis] && self.scroll[axis] < limits[axis])
            })
        {
            self.align_marquee_scroll(tree, scroll);
        }
    }

    fn align_marquee_scroll(&self, tree: &mut UiTree, scroll: &mut MarqueeScroll) {
        let node = scroll.lease.owner().node();
        let native = tree.scroll_limit(node).map(f64::from);
        let limits = self.scroll_limits();
        let offset = std::array::from_fn(|axis| {
            self.scroll[axis]
                .min(native[axis] / 2.0)
                .max(native[axis] - (limits[axis] - self.scroll[axis])) as f32
        });
        let _ = tree.set_scroll_offset(node, offset);
        scroll.offset = Some(tree.scroll_offset(node).map(f64::from));
    }

    fn update_marquee(&mut self, tree: &mut UiTree, drag: &mut MarqueeDrag) {
        self.read_marquee_scroll(tree, drag);
        drag.bands = self
            .marquee_point(tree, drag.owner.node(), drag.point)
            .and_then(|end| self.marquee_bands(drag.start, end));
        let seat = drag.lease().seat();
        drag.first = drag
            .bands
            .clone()
            .and_then(|bands| self.single_marquee_key(tree, seat, bands));
    }

    fn marquee_point(&self, tree: &UiTree, owner: NodeId, point: [f32; 2]) -> Option<[f64; 2]> {
        let point = viewport_point(tree, owner, point)?;
        Some(std::array::from_fn(|axis| {
            self.scroll[axis] + point[axis].clamp(0.0, self.viewport[axis])
        }))
    }

    pub(super) fn marquee_selected(&self, tree: &UiTree, key: &RowKey) -> bool {
        let selected = self.selected().contains(key);
        let Some(drag) = self
            .marquee_drag
            .as_ref()
            .filter(|drag| drag.is_active() && drag.scope == self.selection_scope())
        else {
            return selected;
        };
        (drag.additive && selected)
            || if self.selected().mode() == fret_core::behaviors::SelectionMode::Single {
                drag.first.as_ref() == Some(key) && (!drag.additive || self.selected().is_empty())
            } else {
                drag.bands.as_ref().is_some_and(|[columns, rows]| {
                    self.cell_of(key).is_some_and(|cell| {
                        columns.contains(&cell.column) && rows.contains(&cell.row)
                    })
                }) && self.item_eligible(tree, drag.lease().seat(), None, key)
            }
    }

    pub(super) fn release_stale_marquee(&mut self, tree: &mut UiTree) {
        if self
            .marquee_drag
            .as_ref()
            .is_some_and(|drag| drag.scope != self.selection_scope())
        {
            self.reset_marquee_drag(tree);
        }
    }

    pub(super) fn reset_marquee_drag(&mut self, tree: &mut UiTree) {
        if let Some(drag) = self.marquee_drag.take() {
            self.release_marquee(tree, drag);
        }
    }

    fn release_marquee(&mut self, tree: &mut UiTree, drag: MarqueeDrag) {
        let lease = drag.lease();
        self.take_selection_press(lease.device(), lease.pointer());
        match drag.capture {
            MarqueeCapture::Armed(mut drag) => {
                drag.end(tree);
            }
            MarqueeCapture::Active(scroll) => {
                scroll.lease.release(tree);
                let owner = scroll.lease.owner();
                if owner.is_live_in(tree) {
                    let _ = tree.remove_subtree(owner.node());
                }
            }
        }
    }
}

fn viewport_point(tree: &UiTree, owner: NodeId, point: [f32; 2]) -> Option<[f64; 2]> {
    let [x, y] = tree.layout_point(owner, point)?;
    let bounds = tree.bounds(owner)?;
    let point = [f64::from(x - bounds.x), f64::from(y - bounds.y)];
    point.into_iter().all(f64::is_finite).then_some(point)
}
