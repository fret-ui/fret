use super::{DriverElement, DriverErrorCode as Error, DriverRoutingReceipt};
use crate::session::HostedSurface;
use accesskit::{Node, NodeId as Address, Role, TreeId};
use fret_a11y::{Accessibility, GraftTarget};
use fret_core::{
    NodeId, OccupantId, SeatId,
    semantics::{A11yCursor, SemanticsFlags, SemanticsRole},
    text::TextLayoutCache,
};
use fret_data::store::StoreId;
use std::collections::HashMap;

const HIDDEN: SemanticsFlags = SemanticsFlags::AGENT_HIDDEN.union(SemanticsFlags::DEBUG_OVERLAY);

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    tree: fret_core::TreeId,
    root: NodeId,
    store: StoreId,
    values: u64,
    privacy: u64,
    geometry: u64,
    input: u64,
    focus: u64,
    window_focused: bool,
    clock: u64,
}

impl Stamp {
    fn read(ui: &HostedSurface) -> Self {
        Self {
            tree: ui.tree.id(),
            root: ui.root,
            store: ui.store.id(),
            values: ui.store.value_revision(),
            privacy: ui.store.privacy_generation(),
            geometry: ui.tree.settled_layout_revision(),
            input: ui.tree.input_activity(),
            focus: ui.tree.focus_revision_for_seat(SeatId::PRIMARY),
            window_focused: ui.tree.window_has_focus(ui.root),
            clock: ui.tree.frame_monotonic_ns(),
        }
    }
}

#[derive(Debug)]
pub(super) struct Target {
    pub address: Address,
    node: NodeId,
    occupant: OccupantId,
    bounds: Option<fret_render::Rect>,
    pub selectable: Option<bool>,
    pub role: SemanticsRole,
}

#[derive(Debug)]
pub(super) struct DriverCaptureLease {
    pub id: u64,
    stamp: Stamp,
    cursor: A11yCursor,
    pub bridge: Accessibility,
    pub targets: Vec<Target>,
    pub queried: Option<usize>,
}

impl DriverCaptureLease {
    pub fn routing(&self, ui: &HostedSurface, point: Option<[f32; 2]>) -> DriverRoutingReceipt {
        let Some(target) = self
            .queried
            .and_then(|token| self.targets.get(token))
            .filter(|target| {
                ui.tree.id() == self.stamp.tree
                    && ui.tree.occupant_id(target.node) == Some(target.occupant)
            })
        else {
            return DriverRoutingReceipt::default();
        };
        let bounds = ui.tree.visual_bounds(target.node);
        DriverRoutingReceipt {
            moved_target: target.bounds != bounds,
            clipped_target: point.is_some_and(|point| {
                bounds.is_some_and(|bounds| bounds.contains(point[0], point[1]))
                    && !ui.tree.point_passes_clips(target.node, point)
            }),
            ..DriverRoutingReceipt::default()
        }
    }

    pub fn valid(&self, ui: &HostedSurface) -> bool {
        self.stamp == Stamp::read(ui)
            && !self.cursor.has_pending(&ui.tree)
            && !ui.tree.has_dirty_visuals()
            && self
                .targets
                .iter()
                .all(|target| ui.tree.occupant_id(target.node) == Some(target.occupant))
    }
}

pub(super) struct Observation {
    pub lease: DriverCaptureLease,
    pub elements: Vec<DriverElement>,
    pub focused: Option<usize>,
}

fn part(ui: &HostedSurface, node: NodeId) -> Option<(String, String)> {
    let owner = ui.controls.part_owner(node)?;
    let root = ui.controls.state(owner.control)?.node();
    let semantics = ui.tree.semantic_node(root)?;
    if semantics.flags.intersects(HIDDEN | SemanticsFlags::SECRET) {
        return None;
    }
    let key = ui.tree.key(root).or(semantics.test_id.as_deref())?;
    Some((key.to_owned(), owner.part.0.to_owned()))
}

fn label(
    item: &Node,
    nodes: &HashMap<Address, Node>,
    public: &HashMap<Address, usize>,
) -> Option<String> {
    if let Some(label) = item.label() {
        return Some(label.to_owned());
    }
    let mut sources = item.labelled_by().to_vec();
    if sources.is_empty()
        && matches!(
            item.role(),
            Role::Button
                | Role::CheckBox
                | Role::DefaultButton
                | Role::Link
                | Role::MenuItem
                | Role::MenuItemCheckBox
                | Role::MenuItemRadio
                | Role::RadioButton
        )
    {
        let mut visit: Vec<_> = item.children().iter().rev().copied().collect();
        while let Some(address) = visit.pop() {
            if !public.contains_key(&address) {
                continue;
            }
            let source = nodes.get(&address)?;
            match source.role() {
                Role::Label | Role::Image => sources.push(address),
                Role::GenericContainer => visit.extend(source.children().iter().rev().copied()),
                _ => {}
            }
        }
    }
    let mut result = String::new();
    for address in sources {
        if !public.contains_key(&address) {
            continue;
        }
        let source = nodes.get(&address)?;
        let value = if source.role() == Role::Label {
            source.value()
        } else {
            source.label()
        };
        if let Some(value) = value {
            if !result.is_empty() {
                result.push(' ');
            }
            result.push_str(value);
        }
    }
    (!result.is_empty()).then_some(result)
}

pub(super) fn capture(
    ui: &HostedSurface,
    text: &mut TextLayoutCache,
    scale: f32,
    id: u64,
) -> Result<Observation, Error> {
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [update]: [_; 1] = bridge
        .update(
            &ui.tree,
            ui.root,
            text,
            GraftTarget {
                tree_id: TreeId::ROOT,
                scale: f64::from(scale),
            },
        )
        .try_into()
        .map_err(|_| Error::Projection)?;
    let root = update.tree.ok_or(Error::Projection)?.root;
    let nodes: HashMap<_, _> = update.nodes.into_iter().collect();
    let mut projection = ui.tree.semantics_projection();
    let mut elements = Vec::new();
    let mut targets = Vec::new();
    let mut public = HashMap::new();
    let mut focused = None;
    let mut visit = vec![(root, None)];
    while let Some((address, mut parent)) = visit.pop() {
        let item = nodes.get(&address).ok_or(Error::Projection)?;
        if let Some(node) = bridge.published_node(TreeId::ROOT, address) {
            let semantic = projection.node(node).ok_or(Error::Projection)?;
            if semantic.flags.intersects(HIDDEN) {
                continue;
            }
            let token = elements.len();
            let visual_bounds = ui.tree.visual_bounds(node);
            let bounds = visual_bounds.unwrap_or_default();
            let mut element = DriverElement {
                element_token: token,
                parent,
                role: format!("{:?}", item.role()),
                state: ui.tree.pseudo_state(node).bits(),
                flags: semantic.flags.bits(),
                bounds: [bounds.x, bounds.y, bounds.width, bounds.height],
                scroll_offset: ui.tree.scroll_offset(node),
                ..DriverElement::default()
            };
            if !semantic.flags.contains(SemanticsFlags::SECRET) {
                public.insert(address, token);
                element.value = item.value().map(str::to_owned);
                element.numeric_value = item.numeric_value();
                element.key = ui.tree.key(node).map(str::to_owned);
                element.test_id = semantic.test_id.as_deref().map(str::to_owned);
                element.part = part(ui, node);
            }
            targets.push(Target {
                address,
                node,
                occupant: ui.tree.occupant_id(node).ok_or(Error::Projection)?,
                bounds: visual_bounds,
                selectable: item.is_selected(),
                role: semantic.role,
            });
            if update.focus == address && ui.tree.window_has_focus(ui.root) {
                focused = Some(token);
            }
            elements.push(element);
            parent = Some(token);
        }
        visit.extend(item.children().iter().rev().map(|&child| (child, parent)));
    }
    for (address, &token) in &public {
        let item = &nodes[address];
        elements[token].label = label(item, &nodes, &public);
        elements[token].active_descendant = item
            .active_descendant()
            .and_then(|target| public.get(&target).copied());
    }
    let lease = DriverCaptureLease {
        id,
        stamp: Stamp::read(ui),
        cursor: ui.tree.subscribe_a11y(),
        bridge,
        targets,
        queried: None,
    };
    Ok(Observation {
        lease,
        elements,
        focused,
    })
}
