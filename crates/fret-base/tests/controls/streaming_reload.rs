use std::fmt::Write;

use fret_base::{BaseRuntime, CONTROL_TAGS, ControlEvent, ControlInput, ControlState, PortDelta};
use fret_core::{
    ChangeSource, InputEvent, NodeId, PointerButton, PointerId, SeatId, UiTree, WakeDemand,
    layout::{LayoutPass, ViewportMetrics},
    semantics::{A11yChange, SemanticsFlags, SemanticsRole},
};
use fret_data::{
    DataStore, MountId, SandboxPolicy, UiValue,
    frame::{PublishedBatch, SettlementOutcome},
    patch::{PatchImpactReport, ReloadDecision, TagSpec},
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};

const SOURCE: &str = r#"@fret(1)
component Slider() wraps headless::Slider {
    state level: Number = 10
    slider(key: "slider", value <=> level, min: 0, max: 100, step: 1, w: 300px, h: 40px) {
        row(key: "rail", w: 300px, h: 24px) @wire(headless::Slider::Track) as export part track {
            row(key: "thumb", w: 12px, h: 18px, a11y_label: "Level") @wire(headless::Slider::Thumb) as export part thumb
        }
        // SLIDER_HELP
    }
}
component ScrubNumber() wraps headless::DragNumber {
    state reading: Number = 20
    drag_number(key: "scrub", value <=> reading, min: 0, max: 300, step: 1, drag_speed: 1, w: 300px, h: 40px) {
        row(w: 300px, h: 40px) {
            text_input(key: "number", w: 160px, h: 36px) @wire(headless::DragNumber::Input) as export part input
            row(key: "handle", w: 60px, h: 36px) @wire(headless::DragNumber::Handle) as export part handle
        }
    }
}
component Checkbox() wraps headless::Checkbox {
    state checked: Bool = false
    row(key: "check", value <=> checked, w: 160px, h: 32px) @wire(headless::Checkbox::Trigger) as export part trigger
}
component Switch() wraps headless::Switch {
    state enabled: Bool = false
    row(key: "switch", value <=> enabled, w: 160px, h: 32px) @wire(headless::Switch::Trigger) as export part trigger
}
component Tabs() wraps headless::Tabs {
    state selected: String? = "first"
    tabs(key: "tabs", value <=> selected, w: 300px, h: 40px) {
        row(w: 300px, h: 32px) @wire(headless::Tabs::Strip) as export part strip {
            row(key: "first", item_key: "first", w: 100px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
            row(key: "second", item_key: "second", w: 100px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
        }
    }
}
component TextField() wraps headless::TextInput {
    state text_value: String = "Initial"
    text_input(key: "editor", value <=> text_value using .blur, w: 300px, h: 36px) as export part input
}
export component Main() {
    scroll_view &viewport(key: "viewport", axis: .y, w: 640px, h: 600px) {
        col &body(w: 620px, h: 1800px) {
            col { text("Earlier prose") }
            Slider()
            ScrubNumber()
            Checkbox()
            Switch()
            Tabs()
            TextField()
            text("Streaming prose", key: "prose")
            // CARDS
        }
    }
}
"#;

fn options() -> BundleMountOptions<'static> {
    BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with(|options| options.capture_properties = true)
}

fn compile(source: &str) -> FretBundle {
    FretBundle::compile_single_module_with_tags(source, CONTROL_TAGS).unwrap()
}

fn progressive_source(chunk: usize) -> String {
    let cards = (0..chunk)
        .map(|index| format!("frame {{ text(\"Card {index}\") }}"))
        .collect::<Vec<_>>()
        .join("\n");
    SOURCE
        .replace(
            "Earlier prose",
            &format!("Earlier prose {}", "grows ".repeat(chunk)),
        )
        .replace(
            "Streaming prose",
            &format!("Streaming prose {}", "東京 ".repeat(chunk)),
        )
        .replace("// CARDS", &cards)
        .replace(
            "// SLIDER_HELP",
            if chunk >= 5 { "text(\"Help\")" } else { "" },
        )
        .replace(
            "key: \"check\",",
            if chunk >= 7 {
                "key: \"check\", a11y_label: \"Accepted terms\","
            } else {
                "key: \"check\","
            },
        )
        .replace(
            "key: \"editor\",",
            if chunk >= 9 {
                "key: \"editor\", placeholder: \"Enter a name\","
            } else {
                "key: \"editor\","
            },
        )
}

struct Scene {
    tree: UiTree,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBundle,
}

impl Scene {
    fn new(source: &str, mount_options: BundleMountOptions<'_>) -> Self {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let mut mount = compile(source)
            .mount("Main", &mut tree, &mut store, mount_options)
            .unwrap();
        base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
        base.flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        let mut scene = Self {
            tree,
            store,
            base,
            mount,
        };
        scene.layout();
        scene
    }

    fn node(&self, key: &str) -> NodeId {
        self.tree.find_by_key(self.mount.root(), key).unwrap()
    }

    fn state(&self, key: &str) -> &ControlState {
        self.base
            .state(self.base.control(self.node(key)).unwrap())
            .unwrap()
    }

    fn layout(&mut self) {
        for _ in 0..2 {
            self.tree
                .layout(LayoutPass::new(ViewportMetrics::new([640.0, 600.0])));
            self.base.sync_range_layout(&mut self.tree);
        }
    }

    fn flush(&mut self) -> PublishedBatch {
        let batch = self
            .store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap();
        self.base
            .flush_bundle(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.base.settle_bundle_edits(
            &mut self.tree,
            &mut self.store,
            &self.mount,
            batch.settlements(),
        );
        batch
    }

    fn reload(&mut self, source: &str) -> PatchImpactReport {
        self.base
            .reload_bundle_streaming(
                &mut self.tree,
                &mut self.store,
                &mut self.mount,
                &compile(source),
                "Main",
                options(),
            )
            .unwrap()
    }

    fn event(&mut self, event: InputEvent) -> bool {
        self.base
            .dispatch(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
            )
            .consumed
    }

    fn pointer(&mut self, point: [f32; 2], down: bool) -> bool {
        let (id, button) = (PointerId::Mouse, PointerButton::Primary);
        self.event(if down {
            InputEvent::PointerDown { id, point, button }
        } else {
            InputEvent::PointerUp { id, point, button }
        })
    }

    fn motion(&mut self, from: [f32; 2], point: [f32; 2]) -> bool {
        self.event(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point,
            delta: [point[0] - from[0], point[1] - from[1]],
        })
    }

    fn activate(&mut self, key: &str) {
        let input = ControlInput::new(
            self.node(key),
            ChangeSource::Keyboard,
            SeatId::PRIMARY,
            ControlEvent::Activate,
        );
        self.base
            .handle(&mut self.tree, &mut self.store, self.mount.root(), input)
            .unwrap();
        self.flush();
    }

    fn assert_parked(&mut self) {
        let _ = self.tree.tick_animations(2.0);
        self.flush();
        let _ = self.tree.admit_anim_frame_requests(self.mount.root());
        assert_eq!(
            self.tree
                .surface_wake_demand(self.mount.root(), 2_000_000_000)
                .demand(),
            WakeDemand::Parked
        );
        assert_eq!(
            self.base
                .surface_timer_wake_demand(&self.tree, self.mount.root(), 2_000_000_000)
                .demand(),
            WakeDemand::Parked
        );
    }
}

#[test]
fn slider_drag_survives_twenty_progressive_chunks_without_snap_back() {
    let (before_prose, _) = SOURCE.split_once("text(\"Streaming prose").unwrap();
    let mut prefix = format!("{before_prose}text(\"Streaming prose");
    let initial = format!("{prefix}\")\n}}}}}}");
    let snapshots = (1..=21).map(move |chunk| {
        match chunk {
            1..=8 => write!(prefix, " 東京{chunk}").unwrap(),
            9 => prefix.push_str("\", key: \"prose\")\n"),
            21 => prefix.push_str("checkbox(key: \"finish\") { row @wire(headless::Checkbox::Trigger) as export part trigger }\n"),
            _ => writeln!(
                prefix,
                "frame {{ col {{ text(\"Card {chunk}\"); switch {{ row @wire(headless::Switch::Trigger) as export part trigger }} }} }}"
            )
            .unwrap(),
        }
        let close_text = if chunk <= 8 { "\")" } else { "" };
        format!("{prefix}{close_text}\n}}}}}}")
    });
    assert_progressive_drag("slider", "thumb", &initial, snapshots);
}

#[test]
fn scrub_number_drag_survives_twenty_progressive_chunks_without_snap_back() {
    assert_progressive_drag("scrub", "handle", SOURCE, (1..=21).map(progressive_source));
}

fn assert_progressive_drag(
    control: &str,
    part: &str,
    initial: &str,
    mut snapshots: impl Iterator<Item = String>,
) {
    let mut scene = Scene::new(initial, options());
    let owner = scene.node(control);
    let target = scene.node(part);
    let semantic_target = if control == "scrub" {
        scene.node("number")
    } else {
        target
    };
    let control_id = scene.base.control(owner).unwrap();
    let occupant = scene.tree.occupant_id(target).unwrap();
    let semantics_id = scene.tree.semantics_id(semantic_target);
    let path = scene
        .mount
        .node_write_binding(owner, "value")
        .unwrap()
        .path();
    let mut cursor = scene.tree.subscribe_a11y();
    let mut point = crate::common::center(&scene.tree, target);
    assert!(scene.pointer(point, true));
    let next = [point[0] + 8.0, point[1]];
    assert!(scene.motion(point, next));
    point = next;
    scene.flush();
    let edit = scene.state(control).edit_key().unwrap();
    let capture = scene.tree.pointer_capture(PointerId::Mouse).unwrap();
    assert_eq!(capture.target(), target);
    if control == "scrub" {
        let thumb = scene.node("thumb");
        assert!(scene.tree.set_focus_in(scene.mount.root(), thumb));
    }
    let focus = scene.tree.focused().unwrap();
    let mut value = scene.state(control).displayed_value().as_f64().unwrap();
    let mut revision = scene.state(control).revision();
    let mut store_revision = scene.store.revision(path);

    for chunk in 1..=20 {
        let previous_image = scene.mount.bundle().header().content_blake3_128;
        let report = scene.reload(&snapshots.next().unwrap());
        assert_ne!(
            scene.mount.bundle().header().content_blake3_128,
            previous_image
        );
        assert_eq!(scene.base.control(owner), Some(control_id));
        assert_eq!(scene.node(part), target);
        assert!(occupant.is_live_in(&scene.tree));
        assert_eq!(
            scene
                .mount
                .node_write_binding(owner, "value")
                .unwrap()
                .path(),
            path
        );
        assert_eq!(scene.tree.pointer_capture(PointerId::Mouse), Some(capture));
        assert_eq!(scene.state(control).edit_key(), Some(edit));
        assert_eq!(scene.tree.focused(), Some(focus));
        assert_eq!(
            scene.state(control).displayed_value().as_f64(),
            Some(value),
            "chunk {chunk}"
        );
        assert!(
            report
                .survivors
                .iter()
                .any(|survivor| survivor.previous() == target
                    && survivor.current() == Some(target)
                    && survivor.resources().capture() == ReloadDecision::Preserve)
        );
        scene.layout();
        let next = [point[0] + 3.0, point[1]];
        assert!(scene.motion(point, next), "chunk {chunk}");
        point = next;
        scene.flush();
        let current = scene.state(control).displayed_value().as_f64().unwrap();
        assert!(current > value, "chunk {chunk}: {current} <= {value}");
        assert!(scene.state(control).revision() >= revision);
        assert!(scene.store.revision(path) >= store_revision);
        assert_eq!(scene.state(control).edit_key(), Some(edit));
        assert_eq!(scene.tree.semantics_id(semantic_target), semantics_id);
        let semantic = scene.tree.semantic_node(semantic_target).unwrap();
        assert_eq!(
            semantic.role,
            if control == "scrub" {
                SemanticsRole::SpinButton
            } else {
                SemanticsRole::Slider
            }
        );
        assert_eq!(
            Some(semantic.numeric.unwrap().value()),
            scene.state(control).accepted_value().as_f64()
        );
        assert!(
            !cursor
                .changes(&scene.tree)
                .unwrap()
                .any(|(node, change)| node == semantic_target && change == A11yChange::Removed)
        );
        value = current;
        revision = scene.state(control).revision();
        store_revision = scene.store.revision(path);
    }
    assert!(scene.pointer(point, false));
    let batch = scene.flush();
    assert!(
        batch
            .settlements()
            .iter()
            .any(|receipt| receipt.tx().0 == edit.tx()
                && matches!(receipt.outcome(), SettlementOutcome::Applied { .. }))
    );
    assert!(scene.tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(scene.state(control).accepted_value().as_f64(), Some(value));
    assert_eq!(
        scene.store.public_value(path).and_then(UiValue::as_f64),
        Some(value)
    );
    let delta = scene.base.take_delta();
    assert!(!delta.cancelled.contains(&edit));
    let mut latest_revision = 0;
    let mut latest_value = None;
    for change in delta.ports {
        if let PortDelta::ValueChanged {
            control,
            current,
            revision,
            ..
        } = change
            && control == control_id
        {
            let current = current.as_f64().unwrap();
            assert!(revision >= latest_revision);
            assert!(latest_value.is_none_or(|previous| current >= previous));
            latest_value = Some(current);
            latest_revision = revision;
        }
    }
    assert_eq!(latest_value, Some(value));
    scene.reload(&snapshots.next().unwrap());
    assert_eq!(scene.state(control).accepted_value().as_f64(), Some(value));
    scene.assert_parked();
}

#[test]
fn local_choices_text_composition_and_scroll_survive_late_props_and_body_growth() {
    let mut scene = Scene::new(SOURCE, options());
    for key in ["check", "switch", "second"] {
        scene.activate(key);
    }
    let editor = scene.node("editor");
    let viewport = scene.node("viewport");
    assert!(scene.tree.set_focus_in(scene.mount.root(), editor));
    assert!(scene.event(InputEvent::TextCommit(" draft".into())));
    assert!(scene.event(InputEvent::ImePreedit {
        text: "候補".into(),
        selection_utf16: None
    }));
    let mark = scene.tree.marked_range_utf16(editor).unwrap();
    let ime_epoch = scene.tree.text_ime_epoch(editor);
    let draft = scene.tree.text_edit(editor).unwrap().draft().to_owned();
    assert!(scene.tree.set_scroll_offset(viewport, [0.0, 180.0]));
    let retained = ["check", "switch", "tabs", "editor", "viewport"]
        .map(|key| (key, scene.tree.occupant_id(scene.node(key)).unwrap()));
    let paths = ["check", "switch", "tabs", "editor"].map(|key| {
        scene
            .mount
            .node_write_binding(scene.node(key), "value")
            .unwrap()
            .path()
    });
    for chunk in 1..=20 {
        scene.reload(&progressive_source(chunk));
        scene.layout();
        for (key, occupant) in retained {
            assert_eq!(scene.node(key), occupant.node());
            assert!(occupant.is_live_in(&scene.tree));
        }
        for (key, path) in ["check", "switch", "tabs", "editor"].into_iter().zip(paths) {
            assert_eq!(
                scene
                    .mount
                    .node_write_binding(scene.node(key), "value")
                    .unwrap()
                    .path(),
                path
            );
        }
        assert_eq!(scene.state("check").accepted_value(), &UiValue::Bool(true));
        assert_eq!(scene.state("switch").accepted_value(), &UiValue::Bool(true));
        assert_eq!(
            scene.state("tabs").accepted_value(),
            &UiValue::from("second")
        );
        assert!(
            scene
                .tree
                .semantic_node(scene.node("second"))
                .unwrap()
                .flags
                .contains(SemanticsFlags::SELECTED)
        );
        assert_eq!(scene.tree.focused(), Some(editor));
        assert_eq!(scene.tree.marked_range_utf16(editor), Some(mark));
        assert_eq!(scene.tree.text_ime_epoch(editor), ime_epoch);
        assert_eq!(scene.tree.text_edit(editor).unwrap().draft(), draft);
        assert_eq!(scene.tree.scroll_offset(viewport), [0.0, 180.0]);
    }
    assert!(scene.event(InputEvent::TextCommit("確定".into())));
    assert_eq!(scene.tree.marked_range_utf16(editor), None);
    assert!(
        scene
            .tree
            .text_edit(editor)
            .unwrap()
            .draft()
            .contains("確定")
    );
    scene.tree.clear_focus_for_seat(SeatId::PRIMARY);
    scene.assert_parked();
}

#[test]
fn rejected_streaming_candidates_leave_a_live_drag_completely_untouched() {
    let namespace = MountId("ai.streaming_rejection".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.limits.max_nodes = 256;
    let mut scene = Scene::new(
        SOURCE,
        options().with(|options| {
            options.sandbox = Some(&policy);
            options.namespace = Some(&namespace);
        }),
    );
    let thumb = scene.node("thumb");
    let start = crate::common::center(&scene.tree, thumb);
    assert!(scene.pointer(start, true));
    let point = [start[0] + 30.0, start[1]];
    assert!(scene.motion(start, point));
    scene.flush();
    let _ = scene.base.take_delta();
    let capture = scene.tree.pointer_capture(PointerId::Mouse);
    let focus = scene.tree.focused();
    let edit = scene.state("slider").edit_key();
    let value = scene.state("slider").displayed_value().clone();
    let revision = scene.store.value_revision();
    let generation = scene.mount.structure_generation();
    let image = scene.mount.bundle().header().content_blake3_128;
    let nodes: Vec<_> = scene
        .mount
        .live_nodes()
        .map(|node| scene.tree.occupant_id(node).unwrap())
        .collect();
    let candidate = compile(&progressive_source(2));
    let mut impossible = policy.clone();
    impossible.limits.max_nodes = 1;
    let conflict = [TagSpec::new("slider", &[])];
    let arguments = [("unknown", UiValue::Bool(true))];
    for rejected_options in [
        options().with(|options| options.sandbox = Some(&impossible)),
        options().with_parameters(&arguments),
        options().with_tags(&conflict),
    ] {
        assert!(
            scene
                .base
                .reload_bundle_streaming(
                    &mut scene.tree,
                    &mut scene.store,
                    &mut scene.mount,
                    &candidate,
                    "Main",
                    rejected_options
                )
                .is_err()
        );
        assert_eq!(scene.tree.pointer_capture(PointerId::Mouse), capture);
        assert_eq!(scene.tree.focused(), focus);
        assert_eq!(scene.state("slider").edit_key(), edit);
        assert_eq!(scene.state("slider").displayed_value(), &value);
        assert_eq!(scene.store.value_revision(), revision);
        assert_eq!(scene.mount.structure_generation(), generation);
        assert_eq!(scene.mount.bundle().header().content_blake3_128, image);
        assert_eq!(scene.mount.live_nodes().count(), nodes.len());
        assert!(
            nodes
                .iter()
                .all(|occupant| occupant.is_live_in(&scene.tree))
        );
        let delta = scene.base.take_delta();
        assert!(delta.ports.is_empty() && delta.parts.is_empty() && delta.cancelled.is_empty());
    }
    scene.reload(&progressive_source(2));
    let next = [point[0] + 10.0, point[1]];
    assert!(scene.motion(point, next));
    assert!(scene.state("slider").displayed_value().as_f64().unwrap() > value.as_f64().unwrap());
    assert!(scene.pointer(next, false));
    scene.flush();
    scene.assert_parked();
}
