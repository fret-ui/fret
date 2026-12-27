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
    projector::Projection,
    registry::{ITEM, project, schema_parts, value_ports},
};

const VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Number);
const READOUT: crate::PartId = crate::PartId("readout");
const PARTS: [ControlPartSpec; 2] = [
    ControlPartSpec::new(ITEM.0, PartCardinality::OneOrMore),
    ControlPartSpec::new(READOUT.0, PartCardinality::ZeroOrOne),
];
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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RatingDomain {
    count: u8,
    half: bool,
}

impl RatingDomain {
    pub(crate) fn read(mut prop: impl FnMut(&str) -> UiValue) -> Self {
        Self {
            count: scalar(&prop("count")).unwrap_or(5.).clamp(1., 20.) as u8,
            half: prop("allow-half").as_bool().unwrap_or(false),
        }
    }

    pub(crate) fn hit(
        &self,
        tree: &UiTree,
        root: fret_core::NodeId,
        parts: &[crate::PartBinding],
        point: [f32; 2],
    ) -> Option<f64> {
        let rtl = is_rtl(tree, root);
        for (index, part) in parts
            .iter()
            .filter(|part| part.owner.part == ITEM)
            .take(usize::from(self.count))
            .enumerate()
        {
            let (Some(point), Some(bounds)) =
                (tree.layout_point(part.node, point), tree.bounds(part.node))
            else {
                continue;
            };
            if bounds.width <= 0.
                || bounds.height <= 0.
                || point[0] < bounds.x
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

    fn step(self) -> f64 {
        if self.half { 0.5 } else { 1. }
    }

    pub(crate) fn normalize_rating_value(self, value: f64) -> f64 {
        (value.clamp(0., f64::from(self.count)) / self.step()).round() * self.step()
    }

    pub(crate) fn value(self, value: &UiValue) -> f64 {
        self.normalize_rating_value(scalar(value).unwrap_or_default())
    }
}

#[derive(Debug, Default)]
pub(crate) struct Rating {
    pub(crate) domain: RatingDomain,
    pub(crate) domain_changed: bool,
    clear: bool,
    pub(crate) hover: crate::hover::HoverTracker,
    pub(crate) preview: Option<f64>,
    label: SmolStr,
    // The semantic API takes an Arc. Prepare the bounded vocabulary once on configuration.
    values: Vec<Arc<SemanticsProperties>>,
}

impl Rating {
    pub(crate) fn configure(&mut self, props: TypedProps<impl Fn(&str) -> UiValue>) {
        let domain = RatingDomain::read(|name| props.raw(name));
        let raw = props.raw("item-label");
        let label = raw.as_str().unwrap_or_default();
        self.clear = props.bool("allow-clear", false);
        self.domain_changed = self.domain != domain;
        if !self.domain_changed && self.label.as_str() == label {
            return;
        }
        self.domain = domain;
        let RatingDomain { count, half } = domain;
        self.label = label.into();
        self.values.clear();
        let step = self.domain.step();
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

    pub(crate) fn value(&self, value: &UiValue) -> f64 {
        self.domain.value(value)
    }

    fn minimum(&self, accepted: f64) -> f64 {
        if self.clear {
            0.
        } else {
            accepted.min(self.domain.step())
        }
    }

    pub(crate) fn user_value(&self, control: &ControlState, value: f64) -> f64 {
        self.domain
            .normalize_rating_value(value)
            .max(self.minimum(self.value(control.accepted_value())))
    }

    pub(crate) fn numeric(&self, control: &ControlState) -> SemanticsNumeric {
        let value = self.value(control.accepted_value());
        SemanticsNumeric {
            value,
            min: self.minimum(value),
            max: f64::from(self.domain.count),
            step: self.domain.step(),
        }
    }

    pub(crate) fn activate(&self, control: &ControlState, hit: Option<f64>) -> f64 {
        let cursor = hit.unwrap_or_else(|| {
            self.value(control.displayed_value())
                .max(self.domain.step())
        });
        if self.clear && cursor == self.value(control.accepted_value()) {
            0.
        } else {
            cursor
        }
    }

    pub(crate) fn key(&self, tree: &UiTree, control: &ControlState, key: KeyCode) -> Option<f64> {
        use NavDirection::{Down, Left, Right, Up};
        let value = self.value(control.displayed_value());
        let min = self.minimum(self.value(control.accepted_value()));
        Some(match key {
            KeyCode::Arrow(direction) => {
                let increment = match direction {
                    Up | NavDirection::UpLeft | NavDirection::UpRight => true,
                    Down | NavDirection::DownLeft | NavDirection::DownRight => false,
                    Right | Left => (direction == Right) != is_rtl(tree, control.node()),
                };
                if increment {
                    value + self.domain.step()
                } else {
                    (value - self.domain.step()).max(min.min(value))
                }
            }
            KeyCode::Home => min,
            KeyCode::End => f64::from(self.domain.count),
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
        let writable = control.writable() && tree.is_available(root);
        if writable {
            projection.semantics.actions = A::SET_VALUE | A::INCREMENT | A::DECREMENT;
            keys = ControlKeys::HORIZONTAL
                | ControlKeys::VERTICAL
                | ControlKeys::EDGES
                | ControlKeys::SPACE
                | ControlKeys::ENTER;
            keys.set(ControlKeys::DELETE | ControlKeys::BACKSPACE, self.clear);
        }
        tree.set_control_focus_mode(root, Some(FocusMode::All));
        tree.set_control_activation(root, writable);
        tree.set_control_keys(root, keys);
        tree.set_strict_pointer_tap(root, true);
        projector.project(tree, control.spec, root, None, projection);
        // Keep the transient preview separate from the slider’s accepted semantic value.
        if let Some(node) = control.part(READOUT) {
            let caption = smol_str::format_smolstr!("{shown} / {}", self.domain.count);
            if tree
                .text_content(node)
                .is_none_or(|text| text.as_str() != caption)
            {
                let _ = tree
                    .node_mut(node)
                    .and_then(|mut node| node.set_text(caption));
            }
        }
        for (index, item) in control
            .parts()
            .iter()
            .filter(|part| part.owner.part == ITEM)
            .enumerate()
        {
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
            Self::configured(&format!("hit: .force, {props}"), 2., "Note", false)
        }

        fn configured(props: &str, score: f64, label: &str, output: bool) -> Self {
            let mut store = DataStore::new();
            for (name, value) in [
                ("score", score.into()),
                ("half", true.into()),
                ("limit", 5.0.into()),
            ] {
                let path = store.path(name);
                assert!(store.set(path, value));
            }
            let mut tree = UiTree::new();
            let mut base = BaseRuntime::default();
            let source = r#"@fret(1)
extern score: Number
extern half: Bool
extern limit: Number
export component Main() {
    scroll_view &viewport(axis: .y, w: 300px, h: 100px) {
        rating &rating(w: 200px, h: 40px, item_label: "LABEL", PROPS) {
            row(w: 200px, h: 40px, hit: .none) {
                row(size: 40px) @wire(headless::Rating::Item) as part item
                row(size: 40px) @wire(headless::Rating::Item) as part item
                row(size: 40px) @wire(headless::Rating::Item) as part item
                row(size: 40px) @wire(headless::Rating::Item) as part item
                row(size: 40px) @wire(headless::Rating::Item) as part item
            }
        }
        OUTPUT
        button &next(w: 60px, h: 160px)
    }
}"#
            .replace("PROPS", props)
            .replace("LABEL", label)
            .replace(
                "OUTPUT",
                if output {
                    r#"text &result(f"{&rating.value}")"#
                } else {
                    ""
                },
            );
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
        fn send(&mut self, event: InputEvent) -> fret_core::InputResponse {
            self.base.dispatch(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
            )
        }
        fn set(&mut self, name: &str, value: UiValue) {
            let path = self.store.path(name);
            assert!(self.store.set(path, value));
            self.flush();
        }
        fn flush(&mut self) {
            self.base
                .flush(&mut self.tree, &mut self.store, &mut self.mount)
                .unwrap();
        }
        fn assert_score(&self, expected: f64) {
            assert_eq!(self.value(), expected);
            assert_eq!(
                self.tree
                    .semantic_node(self.node)
                    .unwrap()
                    .numeric
                    .unwrap()
                    .value,
                expected
            );
            let result = self.mount.named_node("result").unwrap();
            assert_eq!(
                self.tree
                    .text_content(result)
                    .unwrap()
                    .as_str()
                    .parse::<f64>()
                    .unwrap(),
                expected
            );
            for i in 1..=5 {
                let state = self.tree.pseudo_state(self.item(i));
                assert_eq!(state.contains(PseudoState::CHECKED), i as f64 <= expected);
                assert_eq!(
                    state.contains(PseudoState::INDETERMINATE),
                    i as f64 == expected + 0.5
                );
            }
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
    fn rating_output_tracks_raw_host_values_and_local_domain_changes() {
        Scene::configured("default_value: 3.6", 2., "", true).assert_score(4.);
        let mut ui = Scene::configured(
            "value <=> score, count: limit, allow_half: half",
            3.6,
            "",
            true,
        );
        ui.assert_score(3.5);
        ui.set("half", false.into());
        ui.assert_score(4.);
        ui.set("limit", 3.0.into());
        ui.assert_score(3.);
        ui.set("half", true.into());
        ui.set("limit", 5.0.into());
        ui.assert_score(3.5);
        ui.set("score", 1.3.into());
        ui.assert_score(1.5);

        let mut ui = Scene::configured("default_value: 3, allow_half: half", 2., "", true);
        ui.semantic(A::SET_VALUE, Some(2.5));
        ui.flush();
        ui.assert_score(2.5);
        ui.base.take_delta();
        ui.set("half", false.into());
        ui.assert_score(3.);
        assert!(ui.base.take_delta().ports.iter().any(|delta| matches!(
            delta,
            crate::PortDelta::ValueChanged {
                previous: UiValue::F64(2.5),
                current: UiValue::F64(3.),
                ..
            }
        )));
        ui.set("half", true.into());
        ui.assert_score(3.);
    }

    #[test]
    fn rating_relative_actions_use_accepted_score_and_protect_positive_minimum() {
        for (half, step) in [(true, 0.5), (false, 1.)] {
            let mut ui = Scene::new(&format!("allow_half: {half}, default_value: 0"));
            for (action, operand, expected) in [
                (A::DECREMENT, None, 0.),
                (A::SET_VALUE, Some(0.), 0.),
                (A::INCREMENT, Some(5.), step),
                (A::DECREMENT, Some(5.), step),
                (A::DECREMENT, None, step),
                (A::SET_VALUE, Some(0.), step),
                (A::INCREMENT, Some(0.), 2. * step),
                (A::DECREMENT, Some(5.), step),
            ] {
                ui.semantic(action, operand);
                assert_eq!(ui.value(), expected);
                let numeric = ui.tree.semantic_node(ui.node).unwrap().numeric.unwrap();
                assert_eq!(numeric.min, expected.min(step));
            }
        }
    }

    #[test]
    fn rating_rejects_malformed_receipts_without_retiring_the_pending_edit() {
        let mut ui = Scene::new("value <=> score");
        ui.click(150.);
        let key = ui.base.state(ui.id).unwrap().edit_key().unwrap();
        for value in [UiValue::List([4.0.into()].into()), UiValue::F64(f64::NAN)] {
            for outcome in [
                WriteOutcome::Accepted {
                    canonical: value.clone(),
                    revision: 2,
                },
                WriteOutcome::Conflict {
                    current: value.clone(),
                    revision: 2,
                },
            ] {
                assert!(
                    !ui.base
                        .acknowledge_write(&mut ui.tree, &mut ui.store, key, outcome)
                );
                assert_eq!(ui.value(), 2.);
                assert_eq!(ui.base.state(ui.id).unwrap().edit_key(), Some(key));
            }
        }
        assert!(ui.base.acknowledge_write(
            &mut ui.tree,
            &mut ui.store,
            key,
            WriteOutcome::Accepted {
                canonical: 4.0.into(),
                revision: 2
            }
        ));
        assert_eq!(ui.value(), 4.);
        ui.click(60.);
        let newer = ui.base.state(ui.id).unwrap().edit_key().unwrap();
        assert_ne!(newer, key);
        ui.pointer(PointerPhase::Move([0., 0.]), 180.);
        assert!(!ui.base.acknowledge_write(
            &mut ui.tree,
            &mut ui.store,
            key,
            WriteOutcome::Rejected(WriteRejection {
                code: "old".into(),
                message: "Old".into()
            })
        ));
        assert_eq!(ui.base.state(ui.id).unwrap().edit_key(), Some(newer));
        assert!(
            ui.tree
                .pseudo_state(ui.item(5))
                .contains(PseudoState::SELECTED)
        );
    }

    #[test]
    fn rating_hover_reconciles_after_scroll_tab_and_idle_layout() {
        let mut ui = Scene::new("default_value: 1");
        ui.pointer(PointerPhase::Move([0., 0.]), 150.);
        assert!(
            ui.tree
                .pseudo_state(ui.item(4))
                .contains(PseudoState::SELECTED)
        );
        assert!(ui.tree.set_focus_in(ui.mount.root(), ui.node));
        ui.key(KeyCode::Tab);
        assert_eq!(ui.tree.focused(), ui.mount.named_node("next"));
        assert!(
            !ui.tree
                .pseudo_state(ui.item(4))
                .contains(PseudoState::SELECTED)
        );
        let mut ui = Scene::new("default_value: 1");
        let viewport = ui.mount.named_node("viewport").unwrap();
        ui.pointer(PointerPhase::Move([1., 0.]), 151.);
        assert!(
            ui.tree
                .pseudo_state(ui.item(4))
                .contains(PseudoState::SELECTED)
        );
        assert!(ui.tree.set_scroll_offset(viewport, [0., 60.]));
        ui.tree.reconcile_pointer_hover(ui.mount.root());
        ui.base.sync_layout(&mut ui.tree);
        assert!(
            !ui.tree
                .pseudo_state(ui.item(4))
                .contains(PseudoState::SELECTED)
        );
        ui.tree.clear_dirty();
        ui.base.sync_layout(&mut ui.tree);
        assert!(ui.tree.dirty_nodes().is_empty());
    }

    #[test]
    fn rating_hover_is_scoped_to_each_device_and_seat() {
        use fret_core::InputDeviceId;
        let mut ui = Scene::new("default_value: 1");
        ui.tree.set_pointer_device_seat(InputDeviceId(2), SeatId(2));
        let mut sample = |device, x: Option<f32>, expected| {
            let event = x.map_or(
                InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                },
                |x| PointerPhase::Move([0., 0.]).at(PointerId::Mouse, [x, 20.]),
            );
            ui.base.dispatch_for_pointer(
                &mut ui.tree,
                &mut ui.store,
                ui.mount.root(),
                event,
                Default::default(),
                (Some(InputDeviceId(device)), None),
            );
            for i in 1..=5 {
                assert_eq!(
                    ui.tree
                        .pseudo_state(ui.item(i))
                        .contains(PseudoState::SELECTED),
                    i <= expected
                );
            }
        };
        sample(1, Some(60.), 2);
        sample(2, Some(140.), 4);
        sample(1, None, 4);
        sample(1, Some(60.), 2);
        sample(1, None, 4);
        sample(2, None, 0);
    }

    #[test]
    fn rating_pen_hover_and_tap_use_transformed_half_star_coordinates() {
        use fret_core::input::{PenInput, PenPhase, PenSample};
        for (props, x) in [
            ("allow_half: true", 130.),
            ("allow_half: true, rotate: 180deg", 70.),
        ] {
            let mut ui = Scene::new(props);
            let pen = |phase| {
                InputEvent::Pen(
                    PenInput {
                        id: 17,
                        phase,
                        sample: PenSample {
                            point: [x, 20.],
                            time_ns: 1,
                            dynamics: Default::default(),
                        },
                        coalesced: Default::default(),
                    }
                    .into(),
                )
            };
            ui.send(pen(PenPhase::Move([0., 0.])));
            assert!(
                ui.tree
                    .pseudo_state(ui.item(4))
                    .contains(PseudoState::SELECTED | PseudoState::INDETERMINATE)
            );
            ui.send(pen(PenPhase::Down(PointerButton::Primary)));
            ui.send(pen(PenPhase::Up(PointerButton::Primary)));
            assert_eq!(ui.value(), 3.5);
        }
    }

    #[test]
    fn rating_backspace_claim_precedes_bubbling_and_respects_engine_routing() {
        use fret_core::{ActionId, EventKind, InputRoutePolicy, InputRoutingVerdict};
        for engine in [false, true] {
            let mut ui = Scene::new("default_value: 3, allow_clear: true");
            assert!(ui.tree.set_focus_in(ui.mount.root(), ui.node));
            let parent = ui.mount.named_node("viewport").unwrap();
            ui.tree
                .set_event_actions(parent, &[(EventKind::KeyDown, ActionId(1))]);
            if engine {
                ui.tree
                    .set_active_stack_scope(parent, Some(InputRoutePolicy::EngineOnly));
            }
            let response = ui.send(InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Backspace, Default::default()),
                repeat: false,
            });
            assert_eq!(
                response.verdict,
                if engine {
                    InputRoutingVerdict::PassToEngine
                } else {
                    InputRoutingVerdict::ControlDefault
                }
            );
            assert!(ui.tree.pending_actions().is_empty());
            assert_eq!(ui.value(), if engine { 3. } else { 0. });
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
    fn rating_read_only_retains_focus_and_leaves_space_to_ancestor_scroll() {
        use fret_core::InputRoutingVerdict;
        // The default hit policy permits the viewport's click handler to bubble.
        let mut ui = Scene::configured("read_only: true, default_value: 2", 2., "Note", false);
        assert!(ui.tree.set_focus_in(ui.mount.root(), ui.node));
        for event in [
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                repeat: false,
            },
            InputEvent::Confirm {
                device: ActiveInputDevice::Gamepad,
                seat: SeatId::PRIMARY,
            },
        ] {
            let response = ui.send(event);
            // Core routes focused keys to ControlDefault even when no owner consumes them.
            assert_eq!(response.verdict, InputRoutingVerdict::ControlDefault);
            assert!(!response.consumed);
            assert_eq!(ui.tree.input_control_key(), None);
            assert!(ui.tree.pending_actions().is_empty());
        }
        let viewport = ui.mount.named_node("viewport").unwrap();
        ui.tree
            .set_click_action(viewport, Some(fret_core::ActionId(7)));
        ui.click(140.);
        assert_eq!(ui.tree.input_activation(), Some(viewport));
        ui.tree.set_click_action(viewport, None);
        assert_eq!(ui.tree.focused(), Some(ui.node));
        ui.key(KeyCode::Space);
        let viewport = ui.mount.named_node("viewport").unwrap();
        assert!(ui.tree.scroll_offset(viewport)[1] > 0.);
        assert_eq!(ui.value(), 2.);
        assert_eq!(ui.tree.focused(), Some(ui.node));
    }

    #[test]
    fn rating_localized_bound_sync_allocates_nothing_after_warmup() {
        let mut ui = Scene::configured(
            "value <=> score, allow_half: true",
            2.,
            "当前评分 {value} / {count} 星",
            false,
        );
        let mut delta = crate::BaseDelta::default();
        let mut cycle = || {
            ui.set("score", 3.5.into());
            ui.set("score", 2.0.into());
            ui.base.take_delta_into(&mut delta);
            ui.tree.clear_dirty();
        };
        for _ in 0..5 {
            cycle();
        }
        let measured = allocation_counter::measure(cycle);
        assert_eq!(measured.bytes_total, 0, "{measured:?}");
    }

    #[test]
    fn warmed_hover_focus_and_key_updates_allocate_nothing() {
        let mut ui = Scene::configured(
            "default_value: 2.0, allow_half: true",
            2.,
            "当前评分 {value} / {count} 星",
            false,
        );
        let mut delta = crate::BaseDelta::default();
        let mut cycle = || {
            ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
            assert!(ui.tree.set_focus_in(ui.mount.root(), ui.node));
            ui.pointer(PointerPhase::Move([0., 0.]), 130.);
            ui.pointer(PointerPhase::Move([0., 0.]), 150.);
            ui.send(InputEvent::PointerLeave {
                id: PointerId::Mouse,
            });
            ui.click(130.);
            assert_eq!(ui.value(), 3.5);
            ui.semantic(A::SET_VALUE, Some(2.));
            ui.semantic(A::INCREMENT, None);
            ui.semantic(A::DECREMENT, None);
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
