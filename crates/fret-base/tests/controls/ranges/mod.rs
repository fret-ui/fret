use crate::fixture::find_by_key;

use std::{sync::Arc, time::Duration};

use fret_base::{
    BaseRuntime, CONTROL_TAGS, ControlAttachErrorKind, ControlState, PartId, WriteOutcome,
    WriteRejection,
};
use fret_core::{
    ActiveInputDevice, CursorIcon, EditMode, EditPhase, InputDeviceId, InputEvent,
    InputRoutingVerdict, KeyCode, Modifiers, NavDirection, NodeId, PhysicalSequenceId,
    PointerButton, PointerId, PseudoState, ScrollPhase, ScrollSample, ScrollSourceId, SeatId,
    Transform2d, UiAction, UiTree,
    input::{CaptureIntercept, CaptureRule, InputOrigin, PointerPhase, PointerSequenceKey},
    layout::{AxisSizing, LayoutPass, Length, ViewportMetrics},
    semantics::{Orientation, SemanticActionRequest, SemanticsActions, SemanticsRole},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiBlueprint, UiValue,
    blueprint::parse_blueprint_with_tags,
    parse_blueprint,
    patch::{MountOptions, MountedBlueprint},
};

struct Surface {
    tree: UiTree,
    store: DataStore,
    runtime: BaseRuntime,
    mount: MountedBlueprint,
    text: TextLayoutCache,
}

impl Surface {
    fn new(source: &str, paths: &[(&str, UiValue)]) -> Self {
        Self::from_blueprint(parse_blueprint(source).unwrap(), paths)
    }

    fn tagged(source: &str, paths: &[(&str, UiValue)]) -> Self {
        Self::from_blueprint(
            parse_blueprint_with_tags(source, CONTROL_TAGS).unwrap(),
            paths,
        )
    }

    fn from_blueprint(blueprint: UiBlueprint, paths: &[(&str, UiValue)]) -> Self {
        let mut store = DataStore::new();
        for (name, value) in paths {
            let path = store.path(name);
            let _ = store.set(path, value.clone());
        }
        let mut tree = UiTree::new();
        let mut runtime = BaseRuntime::default();
        let mount = runtime
            .mount(
                &mut tree,
                &mut store,
                blueprint,
                "Orrery",
                MountOptions::default(),
            )
            .unwrap();
        let mut surface = Self {
            tree,
            store,
            runtime,
            mount,
            text: TextLayoutCache::new(),
        };
        surface.layout();
        surface
    }

    fn layout(&mut self) {
        for _ in 0..2 {
            self.tree.layout(
                LayoutPass::new(ViewportMetrics::new([320.0, 220.0]))
                    .with_text(&mut self.text, 1.0),
            );
            self.runtime.sync_range_layout(&mut self.tree);
        }
    }

    fn node(&self, key: &str) -> NodeId {
        self.mount
            .live_nodes()
            .find(|&node| {
                crate::fixture::matches_key(&self.tree, &self.store, &self.mount, node, key)
                    || self
                        .tree
                        .semantic_node(node)
                        .is_some_and(|semantics| semantics.test_id.as_deref() == Some(key))
            })
            .unwrap()
    }

    fn state(&self, key: &str) -> &ControlState {
        self.runtime
            .state(self.runtime.control(self.node(key)).unwrap())
            .unwrap()
    }

    fn focus(&mut self, key: &str) {
        let node = self.node(key);
        assert!(
            self.tree
                .set_focus_for_seat(self.mount.root(), SeatId::PRIMARY, node)
        );
    }

    fn dispatch(&mut self, event: InputEvent) -> bool {
        self.runtime
            .dispatch(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
            )
            .consumed
    }

    fn pointer(&mut self, button: PointerButton, point: [f32; 2], down: bool) -> bool {
        let id = PointerId::Mouse;
        self.dispatch(if down {
            InputEvent::PointerDown { id, point, button }
        } else {
            InputEvent::PointerUp { id, point, button }
        })
    }

    fn motion(&mut self, from: [f32; 2], to: [f32; 2]) -> bool {
        self.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: to,
            delta: [to[0] - from[0], to[1] - from[1]],
        })
    }

    fn key(&mut self, key: KeyCode, modifiers: Modifiers) -> bool {
        self.dispatch(crate::common::modified_key_down(key, modifiers))
    }

    fn center(&self, key: &str) -> [f32; 2] {
        crate::common::center(&self.tree, self.node(key))
    }

    fn type_number(&mut self, input: &str) {
        self.focus("dial");
        let editor = self.node("dial");
        if !self.tree.is_text_editing(editor) {
            self.tree.set_text_editing(editor, true);
        }
        let len = self
            .tree
            .text_edit(editor)
            .unwrap()
            .draft()
            .encode_utf16()
            .count();
        let _ = self.tree.set_text_selection_utf16(editor, [0, len]);
        assert!(
            self.dispatch(InputEvent::TextCommit(input.into())),
            "{input}"
        );
    }

    fn actions(&mut self) -> Vec<UiAction> {
        self.store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>()
    }

    fn update(&mut self, name: &str, value: impl Into<UiValue>) {
        let path = self.store.path(name);
        assert!(self.store.set(path, value.into()));
        self.runtime
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.layout();
    }

    fn semantic(&mut self, key: &str, action: SemanticsActions, value: Option<f64>) -> bool {
        let target = self.node(key);
        let request = SemanticActionRequest::new(&self.tree, target, action, value);
        self.runtime
            .dispatch_semantic(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                SeatId::PRIMARY,
                request,
            )
            .is_some()
    }
}

fn values(numbers: &[f64]) -> UiValue {
    UiValue::List(numbers.iter().copied().map(UiValue::F64).collect())
}

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1.0e-5,
        "expected {expected}, got {actual}"
    );
}

fn assert_active_drag(
    source: &str,
    handle: &str,
    owner: &str,
    step: [f32; 2],
    target: Option<&str>,
) {
    let mut ui = Surface::new(source, &[]);
    let node = ui.node(handle);
    let target = target.map(|key| ui.node(key));
    let mut point = ui.center(handle);
    assert!(ui.pointer(PointerButton::Primary, point, true));
    // A leased viewport commits every move. Other ranges expose the live draft
    // visually and publish the accepted semantic value on release.
    let scalar = |value: &UiValue| match value {
        UiValue::I64(number) => *number as f64,
        _ => value.as_f64().unwrap(),
    };
    let current = |ui: &Surface| {
        if let Some(viewport) = target.filter(|_| step[1] != 0.) {
            f64::from(ui.tree.scroll_offset(viewport)[1])
        } else {
            scalar(ui.state(owner).displayed_value())
        }
    };
    let numeric = |ui: &Surface| {
        ui.tree
            .control_semantics(node)
            .unwrap()
            .numeric
            .unwrap()
            .value
    };
    // Cross the drag threshold before sampling continuous movement.
    let start = [point[0] + step[0] * 4., point[1] + step[1] * 4.];
    assert!(ui.motion(point, start));
    point = start;
    let mut previous = current(&ui);
    for frame in 0..16 {
        let next = [point[0] + step[0], point[1] + step[1]];
        let stats = allocation_counter::measure(|| assert!(ui.motion(point, next)));
        let projection = ui.tree.control_semantics(node).unwrap();
        assert_eq!(projection.controls.as_slice(), target.as_slice());
        let value = current(&ui);
        assert!(
            value > previous,
            "{handle} frame {frame}: {previous} -> {value}"
        );
        if step[1] != 0. {
            near(numeric(&ui), value);
        } else {
            near(numeric(&ui), scalar(ui.state(owner).accepted_value()));
        }
        if frame >= 2 {
            assert_eq!(stats.bytes_total, 0, "{handle} frame {frame}: {stats:?}");
        }
        point = next;
        previous = value;
    }
    assert!(ui.pointer(PointerButton::Primary, point, false));
    near(numeric(&ui), previous);
}

mod number;
mod scrolling;
mod slider;
mod slider_gestures;
mod split_pane;

const SLIDER: &str = r#"
@fret(1)
extern channels: List<Number>
extern limit: Number
export component Orrery() {
    row &case(key: "case", w: 320px, h: 110px) {
        slider &beam(
            key: "beam",
            value <=> channels,
            min: 0,
            max: 100,
            step: 5,
            collision: .@COLLISION@,
            min_steps_between_values: 2,
            w: 300px,
            h: 40px,
        ) {
            row &bracket(w: 300px, h: 40px) {
                row &groove(key: "groove", w: 300px, h: 24px) @wire(headless::Slider::Track) as export part track {
                    row &band(key: "band", hit: .none) @wire(headless::Slider::Fill) as export part fill
                    row(key: "peg-a", w: 12px, h: 18px, a11y_label: "First collar") @wire(headless::Slider::Thumb) as export part thumb
                    row(key: "peg-b", w: 12px, h: 18px, a11y_label: "Second collar") @wire(headless::Slider::Thumb) as export part thumb
                    row(key: "peg-c", w: 12px, h: 18px, a11y_label: "Third collar") @wire(headless::Slider::Thumb) as export part thumb
                }
            }
        }
    }
}
"#;
