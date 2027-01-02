pub(crate) use crate::runtime::carousel;
pub(crate) use crate::runtime::input_capture;
pub(crate) use crate::runtime::slot_transfer;
pub(crate) use crate::runtime::sortable;
pub(crate) use crate::runtime::typewriter;
pub(crate) mod controlled;
pub(crate) mod meter;
pub(crate) mod motion_channel;
pub(crate) mod pointer_lease;
pub(crate) mod props;
pub(crate) mod rating;
pub(crate) mod reveal;
pub(crate) mod split_pane;
pub(crate) mod subtree;
pub(crate) mod tabs;
pub(crate) mod toggle;

use fret_core::{NodeId, PseudoState, UiTree, behaviors::Interaction};
use fret_data::{DataStore, UiValue, WriterAuthority};

pub use fret_core::{CollectionTopology, NavDelegate, SelectionCore};

use crate::{
    ControlKind, ControlProjector, ControlReadView, ControlState, EditProposal,
    runtime::{
        choices::Choices, collection::Collection, disclosure::Disclosure, drag_number,
        form::FormBehavior, layers::Layers, menus::Menus, range::Range, toasts::Deck,
        tree_view::TreeView,
    },
};

pub(crate) fn surface_high_contrast(tree: &UiTree, store: &DataStore, surface: NodeId) -> bool {
    store
        .surface_environment_path(tree.id(), surface, "$env.high-contrast")
        .and_then(|path| store.get(path))
        .and_then(UiValue::as_bool)
        .unwrap_or(false)
}

/// Input dispatch is bound to the requesting seat. Shared semantic actions are
/// projected once for the surface and checked against the requesting seat at dispatch.
#[derive(Clone, Copy)]
pub(crate) enum ControlAdmission {
    Routed(NodeId, fret_core::SeatId),
    Semantic(NodeId),
}

impl ControlAdmission {
    /// Delegated buttons use activation scope (including menu openers) but may
    /// not change a read-only owner anywhere along the delegation path.
    pub(crate) fn allows_wrapped_activation(self, tree: &UiTree, target: NodeId) -> bool {
        let (Self::Routed(surface, _) | Self::Semantic(surface)) = self;
        let read_only = PseudoState::READ_ONLY;
        self.allows(tree, target, Interaction::Activate)
            && !tree.pseudo_state(surface).contains(read_only)
            && std::iter::successors(Some(target), |&node| tree.parent(node))
                .all(|node| !tree.pseudo_state(node).contains(read_only))
    }

    pub(crate) fn allows(self, tree: &UiTree, target: NodeId, intent: Interaction) -> bool {
        match self {
            // Core owns ancestor eligibility (including exits), mount lifetime, modal
            // scopes, pointer layers, focus traps and the activation-opener exception.
            Self::Routed(surface, seat) => {
                tree.can_interact_for_seat(surface, seat, target, intent)
            }
            Self::Semantic(surface) => tree.can_interact_on_surface(surface, target, intent),
        }
    }
}

/// Returns whether `node` is live, non-exiting, within `root`, and semantically projectable
/// across its entire ancestor chain up to `root`.
pub(crate) fn semantic_relation_target(tree: &UiTree, root: NodeId, node: NodeId) -> bool {
    use fret_core::semantics::SemanticsFlags as Flags;
    if tree.kind(node).is_none()
        || !crate::runtime::within(tree, node, root)
        || !tree.is_available(node)
        || tree.is_exiting_subtree(node)
    {
        return false;
    }
    std::iter::successors(Some(node), |&current| {
        (current != root).then(|| tree.parent(current)).flatten()
    })
    .all(|current| {
        let flags = tree.semantic_flags(current);
        fret_core::NodeEligibility::projects_semantics(flags)
            && !flags.intersects(Flags::HIDDEN | Flags::SECRET | Flags::AGENT_HIDDEN)
    })
}

impl ControlState {
    pub(crate) fn writer_authority(&self, store: &DataStore) -> WriterAuthority {
        self.live_writer(store)
    }
}

#[derive(Debug)]
pub(crate) enum Feedback {
    Toast(Box<Deck>),
    Meter(meter::Meter),
}

impl Feedback {
    pub fn new(kind: ControlKind) -> Self {
        if kind == ControlKind::ToastViewport {
            Self::Toast(Box::default())
        } else {
            Self::Meter(meter::Meter::default())
        }
    }

    pub fn configure(&mut self, prop: props::TypedProps<'_>) {
        match self {
            Self::Toast(deck) => deck.configure(prop),
            Self::Meter(meter) => *meter = meter::Meter::from_props(prop),
        }
    }

    pub fn default_value(&self) -> UiValue {
        match self {
            Self::Toast(_) => UiValue::Bool(false),
            Self::Meter(meter) => UiValue::F64(meter.min),
        }
    }

    pub fn accepts(&self, value: &UiValue) -> bool {
        match self {
            Self::Toast(_) => matches!(value, UiValue::Null | UiValue::Bool(_)),
            Self::Meter(_) => *value == UiValue::Null || props::scalar(value).is_some(),
        }
    }

    pub fn project(&self, projector: &ControlProjector, tree: &mut UiTree, control: &ControlState) {
        match self {
            Self::Toast(deck) => deck.project(projector, tree, control),
            Self::Meter(meter) => meter.project(projector, tree, control),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Behavior {
    Toggle(toggle::Toggle),
    Tabs(Box<tabs::Tabs>),
    DragNumber(Box<drag_number::DragNumber>),
    Choices(Box<Choices>),
    Form(Box<FormBehavior>),
    Rating(Box<rating::Rating>),
    Range(Box<Range>),
    Collection(Box<Collection>),
    Disclosure(Box<Disclosure>),
    Menus(Box<Menus>),
    Layers(Box<Layers>),
    Feedback(Box<Feedback>),
    TreeView(Box<TreeView>),
    Carousel(Box<carousel::Carousel>),
    Typewriter(Box<typewriter::Typewriter>),
    SlotTransfer(Box<slot_transfer::SlotTransfer>),
    Sortable(Box<sortable::Sortable>),
    InputCapture(Box<input_capture::InputCapture>),
}

impl Behavior {
    pub fn new(kind: ControlKind) -> Self {
        match kind {
            ControlKind::Toggle => Self::Toggle(toggle::Toggle::default()),
            ControlKind::Tabs => Self::Tabs(Box::default()),
            ControlKind::DragNumber => Self::DragNumber(Box::default()),
            ControlKind::Button
            | ControlKind::HoldButton
            | ControlKind::Switch
            | ControlKind::Checkbox
            | ControlKind::CheckboxGroup
            | ControlKind::RadioGroup
            | ControlKind::ToggleGroup
            | ControlKind::Toolbar => Self::Choices(Box::new(Choices::new(kind))),
            ControlKind::Rating => Self::Rating(Box::default()),
            ControlKind::Field
            | ControlKind::Fieldset
            | ControlKind::Form
            | ControlKind::PinInput => Self::Form(Box::new(FormBehavior::new(kind))),
            ControlKind::Slider
            | ControlKind::SplitPane
            | ControlKind::ResizablePanelGroup
            | ControlKind::ScrollBar
            | ControlKind::ScrollArea => Self::Range(Box::new(Range::new(kind))),
            ControlKind::Listbox
            | ControlKind::Select
            | ControlKind::Combobox
            | ControlKind::Autocomplete
            | ControlKind::CommandPalette => Self::Collection(Box::new(Collection::new(kind))),
            ControlKind::Collapsible | ControlKind::Accordion => {
                Self::Disclosure(Box::new(Disclosure::new(kind)))
            }
            ControlKind::Menu
            | ControlKind::MenuBar
            | ControlKind::ContextMenu
            | ControlKind::MenuItem
            | ControlKind::MenuItemCheckbox
            | ControlKind::MenuItemRadio
            | ControlKind::RadialMenu => Self::Menus(Box::new(Menus::new(kind))),
            ControlKind::Dialog
            | ControlKind::AlertDialog
            | ControlKind::Sheet
            | ControlKind::Drawer
            | ControlKind::Popover
            | ControlKind::Tooltip
            | ControlKind::HoverCard => Self::Layers(Box::new(Layers::new(kind))),
            ControlKind::ToastViewport | ControlKind::Meter => {
                Self::Feedback(Box::new(Feedback::new(kind)))
            }
            ControlKind::TreeView => Self::TreeView(Box::new(TreeView::new(kind))),
            ControlKind::Carousel => Self::Carousel(Box::default()),
            ControlKind::Typewriter => Self::Typewriter(Box::default()),
            ControlKind::SlotTransfer => Self::SlotTransfer(Box::default()),
            ControlKind::Sortable => Self::Sortable(Box::default()),
            ControlKind::InputCapture => Self::InputCapture(Box::default()),
        }
    }

    pub fn configure(
        &mut self,
        prop: impl Fn(&str) -> UiValue,
        now: std::time::Duration,
        view: Option<fret_core::layout::ViewportMetrics>,
    ) {
        self.configure_props(props::TypedProps::new(&prop).with_view(view), now);
    }

    fn configure_props(&mut self, prop: props::TypedProps<'_>, now: std::time::Duration) {
        match self {
            Self::Toggle(toggle) => {
                toggle.reset_on_disable = prop.bool("reset-on-disable", false);
            }
            Self::Typewriter(tw) => tw.configure(prop, now),
            Self::SlotTransfer(st) => st.configure(prop),
            Self::Sortable(sortable) => sortable.configure(prop),
            Self::InputCapture(cap) => cap.configure(prop),
            Self::Tabs(tabs) => tabs.configure(prop),
            Self::DragNumber(number) => number.configure(prop),
            Self::Choices(choices) => choices.configure(prop),
            Self::Form(form) => form.configure(prop),
            Self::Rating(rating) => rating.configure(prop),
            Self::Range(range) => range.configure(prop),
            Self::Collection(collection) => collection.configure(prop),
            Self::Disclosure(disclosure) => disclosure.configure(prop),
            Self::Menus(menus) => menus.configure(prop),
            Self::Layers(layers) => layers.configure(prop),
            Self::Feedback(feedback) => feedback.configure(prop),
            Self::TreeView(tree) => tree.configure(prop),
            Self::Carousel(carousel) => carousel.configure(prop),
        }
    }

    pub fn default_value(&self) -> UiValue {
        match self {
            Self::Toggle(_) => UiValue::Bool(false),
            Self::Carousel(carousel) => carousel.default_value(),
            Self::Typewriter(tw) => tw.default_value(),
            Self::SlotTransfer(st) => st.default_value(),
            Self::Sortable(sortable) => sortable.default_value(),
            Self::InputCapture(cap) => cap.default_value(),
            Self::Tabs(tabs) => tabs
                .tabs
                .first()
                .map_or(UiValue::Null, |tab| tab.row_key.to_value()),
            Self::DragNumber(number) => number.value(0.0),
            Self::Choices(choices) => choices.default_value(),
            Self::Form(form) => form.default_value(),
            Self::Rating(_) => UiValue::F64(0.),
            Self::Range(range) => range.default_value(),
            Self::Collection(collection) => collection.default_value(),
            Self::Disclosure(disclosure) => disclosure.default_value(),
            Self::Menus(menus) => menus.default_value(),
            Self::Layers(layers) => layers.default_value(),
            Self::Feedback(feedback) => feedback.default_value(),
            Self::TreeView(tree) => tree.default_value(),
        }
    }

    pub fn activation(&self, target: NodeId, view: ControlReadView<'_>) -> Option<EditProposal> {
        match self {
            Self::Toggle(_) => toggle::step((), toggle::Event::Activate, view).proposal,
            Self::Tabs(tabs) => tabs::step(tabs, tabs::Event::Activate(target), view).proposal,
            Self::DragNumber(_)
            | Self::Choices(_)
            | Self::Form(_)
            | Self::Rating(_)
            | Self::Range(_)
            | Self::Collection(_)
            | Self::Disclosure(_)
            | Self::Menus(_)
            | Self::Layers(_)
            | Self::Feedback(_)
            | Self::TreeView(_)
            | Self::Carousel(_)
            | Self::Typewriter(_)
            | Self::SlotTransfer(_)
            | Self::Sortable(_)
            | Self::InputCapture(_) => None,
        }
    }

    pub fn accepts(&self, value: &UiValue) -> bool {
        match self {
            Self::Toggle(_) => matches!(value, UiValue::Bool(_) | UiValue::Null),
            Self::Carousel(carousel) => carousel.accepts(value),
            Self::Typewriter(tw) => tw.accepts(value),
            Self::SlotTransfer(st) => st.accepts(value),
            Self::Sortable(sortable) => sortable.accepts(value),
            Self::InputCapture(cap) => cap.accepts(value),
            Self::Tabs(_) => matches!(
                value,
                UiValue::Null | UiValue::Str(_) | UiValue::I64(_) | UiValue::U64(_)
            ),
            Self::DragNumber(number) => number.accepts(value),
            Self::Choices(choices) => choices.accepts(value),
            Self::Form(form) => form.accepts(value),
            Self::Rating(_) => props::scalar(value).is_some(),
            Self::Range(range) => range.accepts(value),
            Self::Collection(collection) => collection.accepts(value),
            Self::Disclosure(disclosure) => disclosure.accepts(value),
            Self::Menus(menus) => menus.accepts(value),
            Self::Layers(layers) => layers.accepts(value),
            Self::Feedback(feedback) => feedback.accepts(value),
            Self::TreeView(tree) => tree.accepts(value),
        }
    }

    pub fn project(&self, projector: &ControlProjector, tree: &mut UiTree, control: &ControlState) {
        match self {
            Self::Toggle(_) => toggle::project(projector, tree, control),
            Self::Tabs(tabs) => tabs.project(projector, tree, control),
            Self::DragNumber(number) => number.project(projector, tree, control),
            Self::Choices(choices) => choices.project(projector, tree, control),
            Self::Form(form) => form.project(projector, tree, control),
            Self::Rating(rating) => rating.project(projector, tree, control),
            Self::Range(range) => range.project(projector, tree, control),
            Self::Collection(collection) => collection.project(projector, tree, control),
            Self::Disclosure(disclosure) => disclosure.project(projector, tree, control),
            Self::Menus(menus) => menus.project(projector, tree, control),
            Self::Layers(layers) => layers.project(projector, tree, control),
            Self::Feedback(feedback) => feedback.project(projector, tree, control),
            Self::TreeView(view) => view.project(projector, tree, control),
            Self::Carousel(behavior) => behavior.project(projector, tree, control),
            Self::Typewriter(behavior) => behavior.project(projector, tree, control),
            Self::SlotTransfer(behavior) => behavior.project(projector, tree, control),
            Self::Sortable(behavior) => behavior.project(projector, tree, control),
            Self::InputCapture(behavior) => behavior.project(projector, tree, control),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use fret_data::{PathOrigin, PathPrivacy, parse_blueprint, patch::MountOptions};

    use super::*;
    use crate::{BaseRuntime, CONTROL_TAGS};

    #[test]
    fn split_pane_reads_typed_orientation_and_geometric_parameters() {
        let module = parse_blueprint(r#"@fret(1)
component Pair(axis: Orientation, limit: Length) {
    split_pane(key: "pair", orientation: axis, value_unit: .pixels, min_first: 0.5rem, min_second: 8dp, reset_size: limit) {
        frame @wire(headless::SplitPane::First) as part first
        frame(key: "divider") @wire(headless::SplitPane::Handle) as part handle
        frame @wire(headless::SplitPane::Second) as part second
    }
}
export component Main() { Pair(axis: .vertical, limit: 12px) }
"#).unwrap().compile(CONTROL_TAGS).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = module
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions::default().with(|options| options.track_changes = true),
            )
            .unwrap();
        let mut runtime = BaseRuntime::default();
        runtime.attach(&mut tree, &mut store, &mount).unwrap();
        let node = tree.find_by_key(mount.root(), "pair").unwrap();
        let id = runtime.control(node).unwrap();
        assert_eq!(
            runtime.state(id).unwrap().accepted_value(),
            &UiValue::F64(12.0)
        );
        assert_eq!(
            mount.active_prop(&store, node, "orientation"),
            Some("vertical".into())
        );
        let divider = tree.find_by_key(mount.root(), "divider").unwrap();
        for scale in [1.0, 1.5] {
            let env = fret_data::SurfaceEnvironment::new(
                fret_core::layout::ViewportMetrics::new([400.0, 320.0]),
                1.0,
                1.0,
            )
            .with_font_scale(scale);
            store.set_surface_environment(&tree, mount.root(), env);
            runtime.flush(&mut tree, &mut store, &mut mount).unwrap();
            let bounds = tree.semantic_node(divider).unwrap().numeric.unwrap();
            assert_eq!(bounds.min(), 8.0 * f64::from(scale));
        }
    }

    #[test]
    fn writer_authority_follows_the_winning_port_and_live_occupant() {
        let module = parse_blueprint(
            r#"
            @fret(1)
            struct Row { id: Int; checked: Bool }
            extern remote: Bool = "model.enabled"
            extern seed: List<Row> = "model.rows"
            export component Main() {
                state enabled: Bool = false
                state rows: List<Row> = seed
                toggle &local_slot { frame @wire(headless::Toggle::Trigger) as export part trigger }
                toggle &local(value <=> enabled) { frame @wire(headless::Toggle::Trigger) as export part trigger }
                toggle &host(value <=> remote) { frame @wire(headless::Toggle::Trigger) as export part trigger }
                toggle &read(value: remote) { frame @wire(headless::Toggle::Trigger) as export part trigger }
                row &rows_source(value <=> rows)
                for item, index in rows key item.id {
                    toggle(key: "projected", value <=> rows[index].checked) { frame @wire(headless::Toggle::Trigger) as export part trigger }
                }
            }
        "#,
        )
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let host = store.path("model.enabled");
        assert!(store.set(host, UiValue::Bool(true)));
        let seed = store.path("model.rows");
        let row = UiValue::Object(Arc::new(
            [
                ("id".into(), UiValue::I64(1)),
                ("checked".into(), UiValue::Bool(false)),
            ]
            .into_iter()
            .collect(),
        ));
        assert!(store.set(seed, UiValue::List([row].into())));
        let mount = module
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions::default().with(|options| options.track_changes = true),
            )
            .unwrap();
        let path = |handle| {
            mount
                .write_binding(mount.named_node(handle).unwrap(), "value")
                .unwrap()
                .path()
        };
        let local = path("local");
        let rows = path("rows_source");
        let mut runtime = BaseRuntime::default();
        runtime.set_transactional_row_source(rows);
        runtime.attach(&mut tree, &mut store, &mount).unwrap();

        let [slot, local_toggle, host_toggle, read, projected] =
            ["local_slot", "local", "host", "read", "projected"].map(|handle| {
                let node = mount
                    .named_node(handle)
                    .or_else(|| {
                        mount.live_nodes().find(|&node| {
                            mount
                                .active_prop(&store, node, "key")
                                .as_ref()
                                .and_then(UiValue::as_str)
                                == Some(handle)
                        })
                    })
                    .unwrap();
                tree.occupant_id(node).unwrap()
            });
        let projection = mount
            .write_binding(projected.node(), "value")
            .unwrap()
            .path();
        assert_eq!(store.origin(projection), Some(PathOrigin::Local));
        for (occupant, expected) in [
            (slot, WriterAuthority::LocalSlot),
            (local_toggle, WriterAuthority::MountedLocalPath(local)),
            (host_toggle, WriterAuthority::HostPath(host)),
            (read, WriterAuthority::ReadOnly),
            (
                projected,
                WriterAuthority::ProjectedHostPath {
                    local: projection,
                    host: rows,
                },
            ),
        ] {
            assert_eq!(
                runtime.resolve_writer_authority(&tree, &store, occupant),
                expected
            );
        }

        tree.retire_occupant(slot.node()).unwrap();
        assert_eq!(
            runtime.resolve_writer_authority(&tree, &store, slot),
            WriterAuthority::ReadOnly
        );
        assert_eq!(
            runtime.resolve_writer_authority(&tree, &DataStore::new(), host_toggle),
            WriterAuthority::ReadOnly
        );
        assert!(store.set_privacy(host, PathPrivacy::Secret));
        assert_eq!(
            runtime.resolve_writer_authority(&tree, &store, host_toggle),
            WriterAuthority::ReadOnly
        );
    }
}
