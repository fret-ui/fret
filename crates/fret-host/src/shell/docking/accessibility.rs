//! Accessible chrome nodes, modal routing and pane tree publication.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::session) enum DockChromeAction {
    ToggleEdgeMode {
        side: dockspace::DockSide,
    },
    HeaderAction {
        group: dockspace::NodeId,
        action: HeaderActionId,
    },
    Splitter {
        id: dockspace::SplitterId,
    },
    ActivateTab {
        tabs_node: dockspace::NodeId,
        key: TabKey,
    },
    CloseTab {
        key: TabKey,
    },
    ToggleOverflow {
        tabs_node: dockspace::NodeId,
    },
}

struct SplitterNode {
    external: accesskit::NodeId,
    neighbors: [Vec<dockspace::NodeId>; 2],
}

impl SplitterNode {
    fn new(neighbors: [Vec<dockspace::NodeId>; 2]) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        // Keep the splitter namespace distinct from tab chrome across remounts.
        static NEXT: AtomicU64 = AtomicU64::new((1 << 62) | (5 << 56));
        Self {
            external: accesskit::NodeId(NEXT.fetch_add(1, Ordering::Relaxed)),
            neighbors,
        }
    }
}

#[derive(Default)]
pub(in crate::session) struct DockAccessibility {
    pub(super) dirty_tabs: HashSet<ItemId>,
    pub(super) actions: Arc<HeaderVisuals>,
    pub(in crate::session) active: bool,
    pub(in crate::session) next_scroll_update: Option<Instant>,
    projection_dirty: bool,
    // Only the current activation's latest batch can suppress a wait-time retry.
    declined: bool,
    pub(in crate::session) pending_projection: bool,
    splitter_focus: Option<dockspace::SplitterId>,
    modal_scope: DockModalScope,
    window_nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
    focus: Option<(accesskit::NodeId, accesskit::TreeId)>,
    chrome_actions: HashMap<accesskit::NodeId, DockChromeAction>,
    splitter_nodes: HashMap<dockspace::SplitterId, SplitterNode>,
    edge_mode_nodes: HashMap<dockspace::DockSide, accesskit::NodeId>,
    pub(in crate::session) panes: HashMap<SurfaceId, PaneAccessibility>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::session) enum DockModalScope {
    #[default]
    Open,
    Pane(SurfaceId),
    Blocked,
}

impl DockModalScope {
    pub(in crate::session) fn blocks(self, target: Option<SurfaceId>) -> bool {
        match self {
            Self::Open => false,
            Self::Pane(allowed) => target != Some(allowed),
            Self::Blocked => true,
        }
    }
}

pub(super) fn dock_chrome_node_id(
    kind: u64,
    tabs_node: dockspace::NodeId,
    key: Option<TabKey>,
) -> accesskit::NodeId {
    const CHROME_TAG: u64 = 1u64 << 62;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, value: u64| {
        for byte in value.to_le_bytes() {
            *h ^= u64::from(byte);
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&mut hash, tabs_node.get());
    if let Some(key) = key {
        match key {
            TabKey::Item(item) => {
                mix(&mut hash, 1);
                mix(&mut hash, item.get());
            }
            TabKey::Layout(node) => {
                mix(&mut hash, 2);
                mix(&mut hash, node.get());
            }
        }
    }
    let payload = hash & ((1u64 << 54) - 1);
    accesskit::NodeId(CHROME_TAG | ((kind & 0x7) << 56) | payload)
}

pub(super) fn dock_rect(rect: LogicalRect, mapping: SurfaceMapping) -> accesskit::Rect {
    let [x0, y0] = mapping
        .physical_point([rect.x() as f32, rect.y() as f32])
        .map(f64::from);
    let [x1, y1] = mapping
        .physical_point([
            (rect.x() + rect.width()) as f32,
            (rect.y() + rect.height()) as f32,
        ])
        .map(f64::from);
    accesskit::Rect::new(x0, y0, x1, y1)
}

pub(in crate::session) struct DockA11yChrome<'a> {
    pub(in crate::session) surface: &'a SolvedSurface,
    pub(in crate::session) dock: &'a Dockspace,
    pub(in crate::session) bindings: &'a HashMap<ItemId, SurfaceId>,
}

fn edge_mode_bounds(surface: &SolvedSurface, side: dockspace::DockSide) -> Option<LogicalRect> {
    let bounds = surface.edge_strip(side)?.mode_bounds?;
    (surface.hit_test(bounds.center()) == Some(fret_dockspace::SurfaceHit::EdgeDockMode { side }))
        .then_some(bounds)
}

pub(super) fn edge_mode_label(
    side: dockspace::DockSide,
    mode: dockspace::EdgeDockMode,
) -> &'static str {
    use dockspace::{DockSide::*, EdgeDockMode::*};
    match (side, mode) {
        (Left, Docked) => "Switch Left drawer to island mode",
        (Right, Docked) => "Switch Right drawer to island mode",
        (Top, Docked) => "Switch Top drawer to island mode",
        (Bottom, Docked) => "Switch Bottom drawer to island mode",
        (Left, Island) => "Switch Left drawer to docked mode",
        (Right, Island) => "Switch Right drawer to docked mode",
        (Top, Island) => "Switch Top drawer to docked mode",
        (Bottom, Island) => "Switch Bottom drawer to docked mode",
    }
}

impl DockAccessibility {
    pub(super) fn retain_chrome_nodes(&mut self, surface: &SolvedSurface) {
        self.edge_mode_nodes.retain(|&side, id| {
            let live = edge_mode_bounds(surface, side).is_some();
            if !live {
                self.chrome_actions.remove(id);
            }
            live
        });
        self.splitter_nodes.retain(|id, node| {
            let live = surface.splitter_neighbors(*id) == Some(&node.neighbors);
            if !live {
                self.chrome_actions.remove(&node.external);
            }
            live
        });
    }

    pub(in crate::session) fn set_active(&mut self, active: bool) {
        *self = Self {
            active,
            projection_dirty: active,
            dirty_tabs: std::mem::take(&mut self.dirty_tabs),
            actions: Arc::clone(&self.actions),
            splitter_focus: self.splitter_focus,
            modal_scope: self.modal_scope,
            ..Default::default()
        };
    }

    pub(in crate::session) fn focus_splitter(&mut self, focus: Option<dockspace::SplitterId>) {
        self.projection_dirty |= self.active && focus != self.splitter_focus;
        self.splitter_focus = focus;
    }

    pub(in crate::session) fn set_modal_scope(&mut self, scope: DockModalScope) -> bool {
        let changed = self.active && self.modal_scope != scope;
        if scope.blocks(None) {
            for (_, id) in self.edge_mode_nodes.drain() {
                self.chrome_actions.remove(&id);
            }
        }
        self.modal_scope = scope;
        self.projection_dirty |= changed;
        changed
    }

    fn retry_projection(&mut self) {
        self.pending_projection = false;
        self.next_scroll_update = None;
        self.projection_dirty = self.active;
        self.window_nodes.clear();
        self.focus = None;
        for pane in self.panes.values_mut() {
            pane.bridge.reset();
            pane.published_tree = None;
            pane.sampled_at = None;
        }
    }

    pub(in crate::session) fn publish_on_wait(&self, semantics_changed: bool) -> bool {
        self.active
            && !self.declined
            && (semantics_changed
                || self.projection_dirty
                || self.pending_projection
                || self.next_scroll_update.is_some())
    }

    pub(in crate::session) fn take_deadline(&mut self, now: Instant) -> Option<Instant> {
        if std::mem::take(&mut self.declined) {
            // Leave the fresh projection for the next external event.
            return None;
        }
        self.pending_projection
            .then_some(now)
            .or(self.next_scroll_update)
    }

    pub(in crate::session) fn chrome_action(
        &self,
        node: accesskit::NodeId,
    ) -> Option<DockChromeAction> {
        self.chrome_actions.get(&node).copied()
    }

    #[cfg(test)]
    pub(in crate::session) fn published_chrome_node(
        &self,
        action: DockChromeAction,
    ) -> Option<accesskit::NodeId> {
        self.chrome_actions
            .iter()
            .find_map(|(&node, &published)| (published == action).then_some(node))
    }

    #[cfg(test)]
    pub(in crate::session) fn publish(
        &mut self,
        panes: &[(SurfaceId, PanePlacement)],
        focused: Option<SurfaceId>,
        mapping: SurfaceMapping,
        context: (
            &mut crate::session::Surfaces,
            &mut TextLayoutCache,
            &mut impl HostApp,
        ),
        now: Instant,
        deliver: impl FnMut(accesskit::TreeUpdate),
    ) {
        self.publish_with_chrome(
            (panes, None, |_| true),
            focused,
            mapping,
            context,
            now,
            deliver,
        );
    }

    pub(in crate::session) fn publish_to_adapter(
        &mut self,
        frame: (
            &[(SurfaceId, PanePlacement)],
            Option<DockA11yChrome<'_>>,
            impl Fn(SurfaceId) -> bool,
        ),
        focused: Option<SurfaceId>,
        mapping: SurfaceMapping,
        context: (
            &mut crate::session::Surfaces,
            &mut TextLayoutCache,
            &mut impl HostApp,
        ),
        now: Instant,
        mut offer: impl FnMut(&mut dyn FnMut() -> accesskit::TreeUpdate),
    ) {
        // The window, pane grafts and final focus update are a single transaction.
        // A declined factory invalidates the batch, including any accepted prefix.
        let mut accepted = true;
        self.publish_with_chrome(frame, focused, mapping, context, now, |update| {
            if accepted {
                let mut pending = Some(update);
                offer(&mut || pending.take().expect("one AccessKit update per factory"));
                accepted = pending.is_none();
            }
        });
        self.declined = !accepted;
        if !accepted {
            self.retry_projection();
        }
    }

    pub(in crate::session) fn publish_with_chrome(
        &mut self,
        (panes, chrome, ready): (
            &[(SurfaceId, PanePlacement)],
            Option<DockA11yChrome<'_>>,
            impl Fn(SurfaceId) -> bool,
        ),
        focused: Option<SurfaceId>,
        mapping: SurfaceMapping,
        (surfaces, text, app): (
            &mut crate::session::Surfaces,
            &mut TextLayoutCache,
            &mut impl HostApp,
        ),
        now: Instant,
        mut deliver: impl FnMut(accesskit::TreeUpdate),
    ) {
        use accesskit::{Action, Affine, Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate};
        self.next_scroll_update = None;
        self.pending_projection = false;
        if !self.active {
            return;
        }
        let root_id = NodeId(u64::MAX);
        let scope = self.modal_scope;
        let visible: HashSet<_> = panes.iter().map(|(surface, _)| *surface).collect();
        self.panes
            .retain(|surface, _| visible.contains(surface) && !scope.blocks(Some(*surface)));
        self.chrome_actions.clear();
        let mut nodes = Vec::new();
        let mut children = Vec::new();
        let mut subtree_updates = Vec::new();
        let mut focus = None;
        let scale = f64::from(mapping.scale());

        if chrome.is_none() {
            self.edge_mode_nodes.clear();
        }
        // Publish native Dock tab strips (including overflowed tabs, close actions, and overflow trigger).
        if let Some(DockA11yChrome {
            surface: dock_surface,
            dock,
            bindings,
        }) = chrome.filter(|_| !scope.blocks(None))
        {
            let layout = dock_surface.layout();
            self.retain_chrome_nodes(dock_surface);
            for edge in &layout.edge_docks {
                let side = edge.side;
                let Some(bounds) = edge_mode_bounds(dock_surface, side) else {
                    continue;
                };
                let id = *self.edge_mode_nodes.entry(side).or_insert_with(|| {
                    use std::sync::atomic::{AtomicU64, Ordering};
                    static NEXT: AtomicU64 = AtomicU64::new((1 << 62) | (7 << 56));
                    NodeId(NEXT.fetch_add(1, Ordering::Relaxed))
                });
                let mut button = Node::new(Role::Button);
                button.set_label(edge_mode_label(edge.physical_side, edge.mode));
                button.set_bounds(dock_rect(bounds, mapping));
                button.add_action(Action::Click);
                self.chrome_actions
                    .insert(id, DockChromeAction::ToggleEdgeMode { side });
                children.push(id);
                nodes.push((id, button));
            }
            for frame in &layout.contained {
                let Some(title) = dock_surface.floating_header(frame.id) else {
                    continue;
                };
                let group = title.node();
                let header = title.header();
                for action in header
                    .leading_actions
                    .iter()
                    .chain(&header.trailing_actions)
                {
                    let Some(bounds) = action.bounds.intersect(frame.clip_bounds) else {
                        continue;
                    };
                    if !matches!(dock_surface.hit_test(bounds.center()), Some(fret_dockspace::SurfaceHit::TabStrip {
                        tabs_node, hit: fret_dockspace::dockspace_chrome::TabStripHit::Action(id), ..
                    }) if tabs_node == group && id == action.id)
                    {
                        continue;
                    }
                    let (id, mut button) = native_dock::header_button(
                        group,
                        action,
                        self.actions.get(group, action.id),
                        mapping,
                    );
                    button.set_bounds(dock_rect(bounds, mapping));
                    self.chrome_actions.insert(
                        id,
                        DockChromeAction::HeaderAction {
                            group,
                            action: action.id,
                        },
                    );
                    children.push(id);
                    nodes.push((id, button));
                }
            }
            for split in layout.all_splitters() {
                let Some(neighbors) = dock_surface.splitter_neighbors(split.id) else {
                    continue;
                };
                let id = self
                    .splitter_nodes
                    .entry(split.id)
                    .or_insert_with(|| SplitterNode::new(neighbors.clone()))
                    .external;
                let mut node = Node::new(Role::Splitter);
                node.set_label("Resize panes");
                node.set_bounds(dock_rect(split.hit_bounds, mapping));
                node.set_orientation(match split.axis {
                    dockspace::Axis::Horizontal => accesskit::Orientation::Vertical,
                    dockspace::Axis::Vertical => accesskit::Orientation::Horizontal,
                });
                if split.operable
                    && let Some(range) = dock_surface.splitter_range(split.id)
                {
                    node.set_numeric_value(range.current);
                    node.set_min_numeric_value(range.min);
                    node.set_max_numeric_value(range.max);
                    node.add_action(accesskit::Action::Focus);
                    node.add_action(accesskit::Action::Increment);
                    node.add_action(accesskit::Action::Decrement);
                    node.add_action(Action::SetValue);
                    self.chrome_actions
                        .insert(id, DockChromeAction::Splitter { id: split.id });
                    if self.splitter_focus == Some(split.id) {
                        focus = Some((id, TreeId::ROOT));
                    }
                } else {
                    node.set_disabled();
                }
                children.push(id);
                nodes.push((id, node));
            }
            for solved_tabs in dock_surface.layout().all_tabs() {
                let Some(strip) = dock_surface.strip(solved_tabs.node) else {
                    continue;
                };
                let Some(header) = solved_tabs.header_bounds else {
                    continue;
                };
                let list_id = dock_chrome_node_id(1, solved_tabs.node, None);
                let mut list_children = Vec::new();
                for member in solved_tabs.visible_members() {
                    let title = match member.key {
                        TabKey::Item(item) => {
                            let surface = bindings
                                .get(&item)
                                .copied()
                                .unwrap_or(SurfaceId(item.get()));
                            app.pane_title(surface).unwrap_or("Pane")
                        }
                        TabKey::Layout(_) => member.layout_title.as_deref().unwrap_or("Group"),
                    };
                    let tab_id = dock_chrome_node_id(2, solved_tabs.node, Some(member.key));
                    let visible_tab = strip.tabs.iter().find(|entry| entry.key == member.key);
                    let popup_row =
                        dock_surface
                            .popup()
                            .filter(|popup| popup.tabs_node() == solved_tabs.node)
                            .and_then(|popup| {
                                popup.menu().rows.iter().find(|row| {
                                    row.key == member.key && row.visible_bounds.is_some()
                                })
                            });
                    let bounds = popup_row
                        .and_then(|row| row.visible_bounds)
                        .or_else(|| visible_tab.map(|entry| entry.visible_bounds))
                        .filter(|rect| rect.width() > 0.0 && rect.height() > 0.0)
                        .or(strip.overflow_menu)
                        .unwrap_or(header);
                    let mut tab = Node::new(Role::Tab);
                    tab.set_label(title);
                    if member
                        .item
                        .is_some_and(|item| self.dirty_tabs.contains(&item))
                    {
                        tab.set_description("Unsaved changes");
                    }
                    tab.set_selected(member.selected);
                    tab.set_bounds(dock_rect(bounds, mapping));
                    tab.add_action(Action::Click);
                    tab.add_action(Action::Focus);
                    if dock.can_close_tab(solved_tabs.node, member.key) {
                        let close_id = dock_chrome_node_id(3, solved_tabs.node, Some(member.key));
                        let close_bounds = popup_row
                            .map_or_else(
                                || visible_tab.and_then(|entry| entry.close_bounds()),
                                |row| row.close_bounds(),
                            )
                            .unwrap_or(bounds);
                        let mut close = Node::new(Role::Button);
                        close.set_label(format!("Close {title}"));
                        close.set_bounds(dock_rect(close_bounds, mapping));
                        close.add_action(Action::Click);
                        tab.set_children(vec![close_id]);
                        self.chrome_actions
                            .insert(close_id, DockChromeAction::CloseTab { key: member.key });
                        nodes.push((close_id, close));
                    }
                    self.chrome_actions.insert(
                        tab_id,
                        DockChromeAction::ActivateTab {
                            tabs_node: solved_tabs.node,
                            key: member.key,
                        },
                    );
                    list_children.push(tab_id);
                    nodes.push((tab_id, tab));
                }
                if let Some(overflow_rect) = strip.overflow_menu {
                    let overflow_id = dock_chrome_node_id(4, solved_tabs.node, None);
                    let mut overflow = Node::new(Role::Button);
                    overflow.set_label("More tabs");
                    overflow.set_expanded(
                        dock_surface
                            .popup()
                            .is_some_and(|popup| popup.tabs_node() == solved_tabs.node),
                    );
                    overflow.set_bounds(dock_rect(overflow_rect, mapping));
                    overflow.add_action(Action::Click);
                    self.chrome_actions.insert(
                        overflow_id,
                        DockChromeAction::ToggleOverflow {
                            tabs_node: solved_tabs.node,
                        },
                    );
                    list_children.push(overflow_id);
                    nodes.push((overflow_id, overflow));
                }
                for action in strip.leading_actions.iter().chain(&strip.trailing_actions) {
                    let (id, button) = native_dock::header_button(
                        solved_tabs.node,
                        action,
                        self.actions.get(solved_tabs.node, action.id),
                        mapping,
                    );
                    self.chrome_actions.insert(
                        id,
                        DockChromeAction::HeaderAction {
                            group: solved_tabs.node,
                            action: action.id,
                        },
                    );
                    list_children.push(id);
                    nodes.push((id, button));
                }
                let mut list = Node::new(Role::TabList);
                list.set_bounds(dock_rect(header, mapping));
                list.set_children(list_children);
                children.push(list_id);
                nodes.push((list_id, list));
            }
        }
        for &(surface, pane) in panes {
            if scope.blocks(Some(surface)) {
                continue;
            }
            let Some((ui, _)) = surfaces.get_mut(&surface) else {
                continue;
            };
            let ready = ready(surface);
            let published_tree = if ready {
                ui.tree_id
            } else if let Some(tree) = self
                .panes
                .get(&surface)
                .and_then(|pane| pane.published_tree)
            {
                tree
            } else {
                continue;
            };
            let graft_id = NodeId(surface.0);
            let mut graft = Node::new(Role::GenericContainer);
            graft.set_tree_id(published_tree);
            let origin = [pane.layout_bounds().x, pane.layout_bounds().y];
            let Some(clip) = pane.clip().intersection(pane.layout_bounds()) else {
                continue;
            };
            let clip = clip.translated([-origin[0], -origin[1]]);
            graft.set_bounds(accesskit::Rect::new(
                f64::from(clip.x),
                f64::from(clip.y),
                f64::from(clip.x + clip.width),
                f64::from(clip.y + clip.height),
            ));
            graft.set_clips_children();
            let [x, y] = mapping.physical_point(origin).map(f64::from);
            graft.set_transform(Affine::new([scale, 0.0, 0.0, scale, x, y]));
            children.push(graft_id);
            nodes.push((graft_id, graft));
            if focus.is_none() && focused == Some(surface) {
                focus = Some((graft_id, published_tree));
            }
            if !ready {
                continue;
            }
            let a11y = self.panes.entry(surface).or_insert_with(|| {
                let mut bridge = crate::a11y::Accessibility::default();
                bridge.set_active(true);
                PaneAccessibility {
                    bridge,
                    sampled_at: None,
                    published_tree: None,
                }
            });
            a11y.bridge.begin_virtual_viewport_publish();
            app.publish_virtual_viewports(surface, ui, &mut a11y.bridge);
            ui.publish_mounted_virtual_viewports_inner(&mut a11y.bridge);
            for mount in app.frame_mounts(surface) {
                ui.publish_bundle_virtual_viewports(mount, &mut a11y.bridge);
            }
            a11y.bridge.finish_auto_virtual_viewport_pass();
            let frame = sample_accessibility_scroll(ui, &mut a11y.sampled_at, now);
            a11y.bridge
                .begin_custom_text_publish(&ui.tree, ui.root, ui.tree_id);
            app.publish_custom_text_a11y(surface, ui, text, &mut a11y.bridge);
            a11y.bridge.finish_custom_text_publish();
            let pane_updates = a11y
                .bridge
                .update_with_scroll(
                    &ui.tree,
                    ui.root,
                    text,
                    crate::a11y::GraftTarget::new(ui.tree_id, scale),
                    frame,
                )
                .into_iter()
                .filter(|update| update.tree_id == ui.tree_id);
            subtree_updates.extend(pane_updates);
            self.pending_projection |= a11y.bridge.has_pending_projection();
            self.next_scroll_update = self
                .next_scroll_update
                .into_iter()
                .chain(a11y.bridge.next_scroll_update_after().map(|dt| now + dt))
                .min();
            a11y.published_tree = Some(ui.tree_id);
        }
        let mut root = Node::new(Role::Window);
        root.set_children(children);
        nodes.push((root_id, root));
        if self.window_nodes != nodes {
            let initial = self.window_nodes.is_empty();
            self.focus = self.focus.filter(|(id, tree)| {
                nodes.iter().any(|(node_id, node)| {
                    id == node_id && node.tree_id().unwrap_or(TreeId::ROOT) == *tree
                })
            });
            deliver(TreeUpdate {
                nodes: nodes.clone(),
                tree: initial.then(|| TreeInfo::new(root_id)),
                tree_id: TreeId::ROOT,
                focus: self.focus.map_or(root_id, |(id, _)| id),
            });
            self.window_nodes = nodes;
        }
        for update in subtree_updates {
            deliver(update);
        }
        if focus != self.focus {
            self.focus = focus;
            deliver(TreeUpdate {
                nodes: Vec::new(),
                tree: None,
                tree_id: TreeId::ROOT,
                focus: focus.map_or(root_id, |(id, _)| id),
            });
        }
        self.projection_dirty = false;
    }
}

impl DockContainer {
    pub(in crate::session) fn published_chrome_action(
        &self,
        node: accesskit::NodeId,
    ) -> Option<DockChromeAction> {
        // A published semantic node can become occluded after a pure raise.
        if !self.presented.as_ref()?.surface.matches(&self.dock) {
            return None;
        }
        self.a11y
            .chrome_action(node)
            .filter(|_| !self.a11y.modal_scope.blocks(None))
    }

    pub(in crate::session) fn header_action_visible(
        &self,
        group: dockspace::NodeId,
        action: HeaderActionId,
    ) -> bool {
        let Some(frame) = &self.presented else {
            return false;
        };
        let surface = &frame.surface;
        let Some(bounds) = surface.header_action_bounds(group, action) else {
            return false;
        };
        !self.a11y.modal_scope.blocks(None)
            && self.chrome.has_header_action(group, action)
            && surface.header_hit_is_current(&self.dock, bounds.center())
            && matches!(surface.hit_test(bounds.center()), Some(fret_dockspace::SurfaceHit::TabStrip {
                tabs_node, hit: fret_dockspace::dockspace_chrome::TabStripHit::Action(id), ..
            }) if tabs_node == group && id == action)
    }

    pub(in crate::session) fn published_pane(
        &self,
        tree: accesskit::TreeId,
        surfaces: &Surfaces,
    ) -> Option<SurfaceId> {
        self.a11y.panes.keys().copied().find(|surface| {
            self.placement(*surface).is_some()
                && surfaces
                    .get(surface)
                    .is_some_and(|(ui, _)| ui.tree_id == tree)
        })
    }
}
