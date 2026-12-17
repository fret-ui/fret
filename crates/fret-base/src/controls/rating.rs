//! One slider tab stop with a logical cursor and a transient pointer preview.
use std::sync::Arc;

use fret_core::{
    FocusMode, KeyCode, NavDirection, PseudoState as P, UiTree,
    input::ControlKeys,
    semantics::{
        Orientation, SemanticsActions as A, SemanticsNumeric, SemanticsProperties,
        SemanticsRole as Role,
    },
};
use fret_data::{
    UiValue,
    schema::{PropSpec, PropType},
};
use smol_str::SmolStr;

use super::props::{TypedProps, scalar, value_props};
use crate::{
    ControlKind, ControlPartSpec, ControlPortSpec, ControlProjector, ControlSpec, ControlState,
    PartCardinality, PortKind,
    logical_axis::is_rtl,
    projector::{Projection, activation},
    registry::{ITEM, project, schema_parts, value_ports},
};

const VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Number);
const PARTS: [ControlPartSpec; 1] = [ControlPartSpec::new(ITEM.0, PartCardinality::OneOrMore)];
const ITEM_STATE: P = P::CHECKED
    .union(P::INDETERMINATE)
    .union(P::SELECTED)
    .union(P::READ_ONLY);
const STATUS: &[&str] = &["data-active", "data-disabled", "data-invalid"];

pub(crate) const SPEC: ControlSpec = ControlSpec {
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &value_ports(VALUE),
    properties: &[
        value_props(VALUE)[0],
        value_props(VALUE)[1],
        PropSpec::new("count", PropType::Scalar),
        PropSpec::new("allow-half", PropType::Bool),
        PropSpec::new("allow-clear", PropType::Bool),
        PropSpec::new("item-label", PropType::Text),
    ],
    projections: &[
        project(None, Role::Slider, P::INVALID.union(P::READ_ONLY), STATUS),
        project(
            Some(ITEM),
            Role::Box,
            ITEM_STATE,
            &["data-active", "data-state"],
        ),
    ],
    visual_outputs: STATUS,
    metadata: crate::spec::TagMetadata::RESETTABLE,
    ..ControlSpec::leaf("rating", ControlKind::Rating)
};

#[derive(Debug, Default)]
pub(crate) struct Rating {
    count: u8,
    half: bool,
    pub(crate) clear: bool,
    pub(crate) preview: Option<f64>,
    label: SmolStr,
    // The semantic API takes an Arc. Prepare the bounded vocabulary once on configuration.
    values: Vec<Arc<SemanticsProperties>>,
}

impl Rating {
    pub(crate) fn configure(&mut self, props: TypedProps<impl Fn(&str) -> UiValue>) {
        let count = props.f64("count", 5.).clamp(1., 20.) as u8;
        let half = props.bool("allow-half", false);
        let label = props.nonempty("item-label").unwrap_or_default();
        self.clear = props.bool("allow-clear", false);
        if (self.count, self.half, &self.label) == (count, half, &label) {
            return;
        }
        self.preview = None;
        self.count = count;
        self.half = half;
        self.label = label;
        self.values.clear();
        let step = self.step();
        for index in 0..=count * if half { 2 } else { 1 } {
            let mut properties = SemanticsProperties::default();
            let value = f64::from(index) * step;
            // A translated template can change the ordering and the separator.
            properties.valuetext = Some(if self.label.contains("{value}") {
                self.label
                    .replace("{value}", &value.to_string())
                    .replace("{count}", &count.to_string())
                    .into()
            } else {
                let space = if self.label.is_empty() { "" } else { " " };
                smol_str::format_smolstr!("{}{space}{value} / {count}", self.label)
            });
            self.values.push(Arc::new(properties));
        }
    }

    fn step(&self) -> f64 {
        if self.half { 0.5 } else { 1. }
    }

    pub(crate) fn snap(&self, value: f64) -> f64 {
        (value.clamp(0., f64::from(self.count)) / self.step()).round() * self.step()
    }

    pub(crate) fn value(&self, value: &UiValue) -> f64 {
        self.snap(scalar(value).unwrap_or_default())
    }

    pub(crate) fn numeric(&self, control: &ControlState) -> SemanticsNumeric {
        SemanticsNumeric {
            value: self.value(control.accepted_value()),
            min: 0.,
            max: f64::from(self.count),
            step: self.step(),
        }
    }

    pub(crate) fn hit(
        &self,
        tree: &UiTree,
        control: &ControlState,
        point: [f32; 2],
    ) -> Option<f64> {
        let rtl = is_rtl(tree, control.node());
        for (index, part) in control
            .parts()
            .iter()
            .take(usize::from(self.count))
            .enumerate()
        {
            let Some(bounds) = tree.visual_bounds(part.node) else {
                continue;
            };
            if point[0] < bounds.x
                || point[0] >= bounds.x + bounds.width
                || point[1] < bounds.y
                || point[1] >= bounds.y + bounds.height
            {
                continue;
            }
            let leading = (point[0] < bounds.x + bounds.width * 0.5) != rtl;
            return Some(index as f64 + if self.half && leading { 0.5 } else { 1. });
        }
        None
    }

    pub(crate) fn activate(&self, control: &ControlState, hit: Option<f64>) -> f64 {
        let cursor = hit.unwrap_or_else(|| self.value(control.displayed_value()).max(self.step()));
        if self.clear && cursor == self.value(control.accepted_value()) {
            0.
        } else {
            cursor
        }
    }

    pub(crate) fn key(&self, tree: &UiTree, control: &ControlState, key: KeyCode) -> Option<f64> {
        use NavDirection::{Down, Left, Right, Up};
        let value = self.value(control.displayed_value());
        let min = if self.clear { 0. } else { self.step() };
        Some(match key {
            KeyCode::Arrow(direction) => {
                let increment = match direction {
                    Up | NavDirection::UpLeft | NavDirection::UpRight => true,
                    Down | NavDirection::DownLeft | NavDirection::DownRight => false,
                    Right | Left => (direction == Right) != is_rtl(tree, control.node()),
                };
                if increment {
                    value + self.step()
                } else {
                    (value - self.step()).max(min.min(value))
                }
            }
            KeyCode::Home => min,
            KeyCode::End => f64::from(self.count),
            KeyCode::Delete | KeyCode::Backspace if self.clear => 0.,
            KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter => self.activate(control, None),
            _ => return None,
        })
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let root = control.node();
        let numeric = self.numeric(control);
        let cursor = self.value(control.displayed_value());
        let preview = self
            .preview
            .filter(|_| control.writable() && tree.is_available(root));
        let shown = preview.unwrap_or(cursor);
        let mut projection = Projection {
            pseudo: control.projected_state(),
            active: preview.is_some(),
            ..Default::default()
        };
        projection.semantics.numeric = Some(numeric);
        projection.semantics.orientation = Some(Orientation::Horizontal);
        projection.semantics.properties = self
            .values
            .get((numeric.value / numeric.step) as usize)
            .cloned();
        let mut keys = ControlKeys::empty();
        if control.writable() && tree.is_available(root) {
            projection.semantics.actions = A::SET_VALUE | A::INCREMENT | A::DECREMENT;
            keys = ControlKeys::HORIZONTAL
                | ControlKeys::VERTICAL
                | ControlKeys::EDGES
                | ControlKeys::SPACE
                | ControlKeys::ENTER;
            keys.set(ControlKeys::DELETE, self.clear);
        }
        activation(tree, root, FocusMode::All, keys);
        tree.set_strict_pointer_tap(root, true);
        projector.project(tree, control.spec, root, None, projection);
        for (index, item) in control.parts().iter().enumerate() {
            let end = index as f64 + 1.;
            let full = shown >= end;
            let half = shown == end - 0.5;
            let mut pseudo = control.projected_state();
            pseudo.set(P::CHECKED, full);
            pseudo.set(P::INDETERMINATE, half);
            pseudo.set(P::SELECTED, preview.is_some() && (full || half));
            projector.project(
                tree,
                control.spec,
                item.node,
                Some(ITEM),
                Projection {
                    pseudo,
                    active: cursor.ceil().max(1.) == end,
                    state: Some(if full {
                        "filled"
                    } else if half {
                        "half"
                    } else {
                        "empty"
                    }),
                    ..Default::default()
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{BaseRuntime, ControlId, WriteOutcome, WriteRejection};
    use fret_core::{
        ActiveInputDevice, InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, PointerButton,
        PointerId, PseudoState, SeatId, UiTree,
        input::PointerPhase,
        layout::{LayoutPass, ViewportMetrics},
        semantics::{SemanticActionRequest, SemanticsActions as A, SemanticsFlags, SemanticsRole},
    };
    use fret_data::{DataStore, UiValue, parse_blueprint, patch::MountedBlueprint};

    struct Scene {
        base: BaseRuntime,
        tree: UiTree,
        store: DataStore,
        mount: MountedBlueprint,
        node: NodeId,
        id: ControlId,
    }

    impl Scene {
        fn new(props: &str) -> Self {
            let mut store = DataStore::new();
            let score = store.path("score");
            assert!(store.set(score, 2.0.into()));
            let mut tree = UiTree::new();
            let mut base = BaseRuntime::default();
            let source = r#"@fret(1)
extern score: Number
export component Main() {
    col(w: 300px, h: 100px) {
        rating &rating(w: 200px, h: 40px, hit: .force, item_label: "Note", PROPS) {
            row(w: 200px, h: 40px, hit: .none) {
                row(size: 40px) as part item
                row(size: 40px) as part item
                row(size: 40px) as part item
                row(size: 40px) as part item
                row(size: 40px) as part item
            }
        }
    }
}"#
            .replace("PROPS", props);
            let mount = base
                .mount(
                    &mut tree,
                    &mut store,
                    parse_blueprint(&source).unwrap(),
                    "Main",
                    Default::default(),
                )
                .unwrap();
            tree.layout(LayoutPass::new(ViewportMetrics::new([300., 100.])));
            let node = mount.named_node("rating").unwrap();
            let id = base.control(node).unwrap();
            Self {
                base,
                tree,
                store,
                mount,
                node,
                id,
            }
        }
        fn send(&mut self, event: InputEvent) {
            self.base.dispatch(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
            );
        }
        fn key(&mut self, key: KeyCode) {
            let stroke = KeyStroke::logical(key, Default::default());
            self.send(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            });
            self.send(InputEvent::KeyUp { stroke });
        }
        fn value(&self) -> f64 {
            self.base
                .state(self.id)
                .unwrap()
                .accepted_value()
                .as_f64()
                .unwrap()
        }
        fn item(&self, index: usize) -> NodeId {
            self.base.state(self.id).unwrap().parts()[index - 1].node
        }
        fn pointer(&mut self, phase: PointerPhase, x: f32) {
            self.send(phase.at(PointerId::Mouse, [x, 20.]));
        }
        fn click(&mut self, x: f32) {
            self.pointer(PointerPhase::Down(PointerButton::Primary), x);
            self.pointer(PointerPhase::Up(PointerButton::Primary), x);
        }
        fn semantic(&mut self, action: A, numeric: Option<f64>) {
            let request = SemanticActionRequest::new(&self.tree, self.node, action, numeric);
            self.base.dispatch_semantic(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                SeatId::PRIMARY,
                request,
            );
        }
    }

    #[test]
    fn hover_click_leave_and_host_veto_are_independent() {
        for (direction, x, trailing) in [("ltr", 130., 150.), ("rtl", 70., 50.)] {
            let mut ui = Scene::new(&format!(
                "direction: .{direction}, value <=> score, allow_half: true"
            ));
            let item = ui.item(4);
            ui.pointer(PointerPhase::Move([0., 0.]), x);
            assert!(
                ui.tree
                    .pseudo_state(item)
                    .contains(PseudoState::INDETERMINATE | PseudoState::SELECTED)
            );
            assert_eq!(ui.value(), 2.);
            assert!(ui.tree.pending_actions().is_empty());
            assert!(ui.base.state(ui.id).unwrap().edit_key().is_none());
            ui.pointer(PointerPhase::Move([0., 0.]), trailing);
            assert!(ui.tree.pseudo_state(item).contains(PseudoState::CHECKED));
            ui.send(InputEvent::PointerLeave {
                id: PointerId::Mouse,
            });
            assert!(
                !ui.tree
                    .pseudo_state(item)
                    .intersects(PseudoState::CHECKED | PseudoState::SELECTED)
            );
            ui.click(x);
            let state = ui.base.state(ui.id).unwrap();
            assert_eq!(state.displayed_value(), &UiValue::F64(3.5));
            let key = state.edit_key().unwrap();
            assert!(ui.base.acknowledge_write(
                &mut ui.tree,
                &mut ui.store,
                key,
                WriteOutcome::Rejected(WriteRejection {
                    code: "locked".into(),
                    message: "Locked".into()
                })
            ));
            assert_eq!(ui.tree.focused(), Some(ui.node));
            assert_eq!(ui.value(), 2.);
            assert_eq!(ui.tree.state_attr(ui.item(2), "data-active"), Some("true"));
            assert!(!ui.tree.pseudo_state(item).intersects(
                PseudoState::CHECKED | PseudoState::SELECTED | PseudoState::INDETERMINATE
            ));
        }
    }

    #[test]
    fn blur_and_moving_outside_drop_hover_without_writing() {
        let mut ui = Scene::new("allow_half: true");
        assert_eq!(ui.value(), 0.);
        let item = ui.item(4);
        for event in [
            PointerPhase::Move([0., 0.]).at(PointerId::Mouse, [250., 20.]),
            InputEvent::WindowFocus(false),
        ] {
            ui.pointer(PointerPhase::Move([0., 0.]), 130.);
            assert!(ui.tree.pseudo_state(item).contains(PseudoState::SELECTED));
            ui.send(event);
            assert!(
                !ui.tree
                    .pseudo_state(item)
                    .intersects(PseudoState::SELECTED | PseudoState::INDETERMINATE)
            );
            assert_eq!(ui.value(), 0.);
            assert!(ui.tree.pending_actions().is_empty());
        }
    }

    #[test]
    fn numeric_actions_navigation_and_clear_share_the_same_grid() {
        let mut ui =
            Scene::new("default_value: 2.26, allow_half: true, allow_clear: true, direction: .rtl");
        assert_eq!(ui.value(), 2.5);
        let node = ui.tree.semantic_node(ui.node).unwrap();
        assert_eq!(node.role, SemanticsRole::Slider);
        let n = node.numeric.unwrap();
        assert_eq!((n.value, n.min, n.max, n.step), (2.5, 0., 5., 0.5));
        assert_eq!(
            node.properties.unwrap().valuetext.as_deref(),
            Some("Note 2.5 / 5")
        );
        assert!(ui.tree.set_focus_in(ui.mount.root(), ui.node));
        for (key, expected) in [
            (KeyCode::Arrow(NavDirection::Right), 2.),
            (KeyCode::Arrow(NavDirection::Left), 2.5),
            (KeyCode::Arrow(NavDirection::Up), 3.),
            (KeyCode::Arrow(NavDirection::Down), 2.5),
            (KeyCode::Home, 0.),
            (KeyCode::End, 5.),
            (KeyCode::Space, 0.),
            (KeyCode::Enter, 0.5),
            (KeyCode::Backspace, 0.),
            (KeyCode::End, 5.),
            (KeyCode::Delete, 0.),
        ] {
            ui.key(key.clone());
            assert_eq!(ui.value(), expected, "{key:?}");
        }
        ui.send(InputEvent::Navigate {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
            direction: NavDirection::Up,
        });
        assert_eq!(ui.value(), 0.5);
        ui.send(InputEvent::Confirm {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        });
        assert_eq!(ui.value(), 0.);
        ui.semantic(A::SET_VALUE, Some(3.7));
        assert_eq!(ui.value(), 3.5);
        ui.semantic(A::INCREMENT, None);
        assert_eq!(ui.value(), 4.);
        ui.semantic(A::DECREMENT, None);
        assert_eq!(ui.value(), 3.5);
        ui.click(70.);
        assert_eq!(ui.value(), 0.);
    }

    #[test]
    fn bounds_and_noneditable_states() {
        for (count, max) in [(0, 1.), (100, 20.)] {
            let mut ui = Scene::new(&format!("count: {count}, default_value: 99"));
            assert_eq!(ui.value(), max);
            assert!(ui.tree.set_focus_in(ui.mount.root(), ui.node));
            ui.key(KeyCode::Home);
            assert_eq!(ui.value(), 1.);
            ui.key(KeyCode::Delete);
            assert_eq!(ui.value(), 1.);
        }
        for (prop, flag, focusable) in [
            ("disabled", SemanticsFlags::DISABLED, false),
            ("read_only", SemanticsFlags::READ_ONLY, true),
        ] {
            let mut ui = Scene::new(&format!("{prop}: true, default_value: 1.7"));
            let node = ui.tree.semantic_node(ui.node).unwrap();
            assert!(node.flags.contains(flag));
            assert!(
                !node
                    .actions
                    .intersects(A::SET_VALUE | A::INCREMENT | A::DECREMENT)
            );
            assert_eq!(ui.tree.set_focus_in(ui.mount.root(), ui.node), focusable);
            ui.pointer(PointerPhase::Move([0., 0.]), 180.);
            assert!(
                !ui.tree
                    .pseudo_state(ui.item(5))
                    .contains(PseudoState::CHECKED)
            );
            ui.click(180.);
            ui.key(KeyCode::End);
            ui.semantic(A::INCREMENT, None);
            assert_eq!(ui.value(), 2.);
        }
    }

    #[test]
    fn warmed_hover_focus_and_key_updates_allocate_nothing() {
        let mut ui = Scene::new("default_value: 2.0, allow_half: true");
        let mut delta = crate::BaseDelta::default();
        let mut cycle = || {
            ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
            assert!(ui.tree.set_focus_in(ui.mount.root(), ui.node));
            ui.pointer(PointerPhase::Move([0., 0.]), 130.);
            ui.pointer(PointerPhase::Move([0., 0.]), 150.);
            ui.send(InputEvent::PointerLeave {
                id: PointerId::Mouse,
            });
            ui.key(KeyCode::Arrow(NavDirection::Up));
            assert_eq!(ui.value(), 2.5);
            ui.key(KeyCode::Arrow(NavDirection::Down));
            assert_eq!(ui.value(), 2.);
            ui.base.take_delta_into(&mut delta);
            ui.tree.drain_actions().for_each(drop);
            ui.tree.clear_dirty();
        };
        for _ in 0..5 {
            cycle();
        }
        let measured = allocation_counter::measure(cycle);
        assert_eq!(measured.bytes_total, 0, "{measured:?}");
    }
}
