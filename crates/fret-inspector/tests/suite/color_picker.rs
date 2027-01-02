use std::borrow::Cow;

use fret_core::{
    ActiveInputDevice, ChangeReason, ChangeSource, CoreEditProposal, EditPhase, EventKind,
    InputDeviceId, InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId,
    NodeKind, NodeStyle, PhysicalSequenceId, PointerButton, PointerId, PointerSequenceKey,
    PseudoState, SeatId, TransactionId, UiAction, UiTree, UiValue, WriterAuthority,
    behaviors::{FocusScope, Layer, LayerKind, OpenPresentation},
    input::{PointerDispatchOptions, PointerPhase},
    layout::{DisplayMode, LayoutPass, Length, Position, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    semantics::{SemanticActionRequest, SemanticsActions as A, SemanticsRole},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, FieldKind, UiReflect, UiSchema,
    blueprint::parse_blueprint_with_tags,
    frame::{AuthoredEdit, SettlementOutcome},
    fret_schema, parse_blueprint,
    patch::{MountOptions, patch_blueprint},
    runtime::BundleMaterialBinding,
    runtime::MountedBundle,
    schema::{UniformDescriptor, UniformType},
};
use fret_inspector::{ColorPickerSession, HistorySink};
use fret_inspector::{
    DocumentEdit, DocumentId, EditHistory, EditReceipt, InspectorController, InspectorTargets,
    ReflectedSink, TargetId, TargetRef, TransactionSink,
    color::{
        ColorEdit, ColorEditKind, ColorNumber, ColorPicker, ColorPickerController,
        ColorPickerEvent, ColorPickerParts, ColorPickerPopover, ColorPlane, ColorReadout,
        ColorSkinError, EV_SOFT_RANGE, EV_STEP, EyedropperRequest,
    },
};
use fret_render::{Color, DrawCmd, DrawList, MaterialId};

#[path = "compound_color_picker.rs"]
mod compound_color_picker;

const SKIN: &str = include_str!("../fixtures/color_picker.fret");
const HDR: Color = Color::from_linear(2.0, 0.5, 0.25, 0.4);
const TAGS: &[fret_data::patch::CustomTagSpec] = &[ColorPickerParts::tag("ink_console")];
const INK_MATERIAL: MaterialId = MaterialId(119);

fn ink_material(path: fret_data::PathId) -> BundleMaterialBinding {
    let uniforms = [
        ("mode", UniformType::Float, 0),
        ("hue", UniformType::Float, 4),
        ("linear", UniformType::Vec4, 16),
    ]
    .map(|(name, kind, offset)| {
        UniformDescriptor::new(name.into(), kind, offset).with_required(true)
    });
    BundleMaterialBinding::new("ink_material", path, &uniforms).unwrap()
}

fn close_to(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} != {expected}"
    );
}

struct Skin {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    picker: ColorPickerController,
    forwarded: Vec<UiAction>,
}

impl Skin {
    fn new() -> Self {
        Self::with_source(SKIN)
    }

    fn with_source(source: &str) -> Self {
        Self::with_tags(source, TAGS)
    }

    fn with_tags(source: &str, tags: &[fret_data::patch::CustomTagSpec]) -> Self {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let material = store.path("ink_material");
        let binding = ink_material(material);
        let generation = store
            .material_registry_mut()
            .register(INK_MATERIAL, binding.layout().clone())
            .unwrap();
        assert!(
            store
                .set_registered_material(material, INK_MATERIAL, generation)
                .unwrap()
        );
        let blocked = store.path("blocked");
        assert!(store.set(blocked, false.into()));
        let mount = parse_blueprint_with_tags(source, tags)
            .unwrap()
            .compile(tags)
            .unwrap()
            .mount_with_admission(
                &mut tree,
                &mut store,
                "InkPanel",
                MountOptions::default()
                    .with(|options| options.track_changes = true)
                    .with_materials(vec![binding]),
            )
            .unwrap();
        let root = mount.named_node("workbench").unwrap();
        let picker = ColorPickerController::attach(
            &mut tree,
            &mut store,
            &mount,
            root,
            ColorPicker::new(HDR).unwrap(),
        )
        .unwrap();
        let mut skin = Self {
            tree,
            store,
            mount,
            picker,
            forwarded: Vec::new(),
        };
        skin.flush();
        skin
    }

    fn color(&self) -> Color {
        self.picker.picker().linear()
    }

    fn node(&self, key: &str) -> NodeId {
        self.mount.named_node(key).unwrap()
    }

    fn flush(&mut self) {
        self.mount.flush(&mut self.tree, &mut self.store).unwrap();
        let delta = self.mount.take_delta(&mut self.store);
        self.picker
            .reconcile(&mut self.tree, &mut self.store, &self.mount, &delta)
            .unwrap();
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([800.0, 600.0])));
    }

    fn send(&mut self, event: InputEvent) -> InputResponse {
        self.send_from(event, None)
    }

    fn send_from(&mut self, event: InputEvent, device: Option<InputDeviceId>) -> InputResponse {
        let surface = self.mount.root();
        let mut response = self.tree.dispatch_with_pointer_options(
            surface,
            event.clone(),
            Default::default(),
            PointerDispatchOptions::default().with(|options| {
                options.device = device;
                options.collect_gestures = None;
            }),
        );
        self.picker
            .handle_input(
                &mut self.tree,
                &mut self.store,
                surface,
                &event,
                &mut response,
            )
            .unwrap();
        self.picker.capture_text_commits(&self.tree, &self.store);
        let batch = self
            .store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap();
        self.picker
            .settle_text_commits(&mut self.tree, &mut self.store, &self.mount)
            .unwrap();
        for action in batch.into_actions() {
            if !self
                .picker
                .handle_action(&mut self.tree, &mut self.store, &self.mount, &action)
                .unwrap()
            {
                self.forwarded.push(action);
            }
        }
        self.flush();
        response
    }

    fn key(&mut self, key: KeyCode) {
        self.send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, Default::default()),
            repeat: false,
        });
    }

    fn point(&self, node: NodeId, x: f32, y: f32) -> [f32; 2] {
        let rect = self.tree.visual_bounds(node).unwrap();
        [rect.x + x * rect.width, rect.y + y * rect.height]
    }

    fn click_node(&mut self, node: NodeId) {
        let point = self.point(node, 0.5, 0.5);
        self.pointer(PointerPhase::Down(PointerButton::Primary), point);
        self.pointer(PointerPhase::Up(PointerButton::Primary), point);
    }

    fn click(&mut self, key: &str) {
        self.click_node(self.node(key));
    }

    fn pointer(&mut self, phase: PointerPhase, point: [f32; 2]) -> InputResponse {
        self.send(phase.at(PointerId::Mouse, point))
    }

    fn draft(&mut self, key: &str, text: &str) {
        let node = self.node(key);
        self.tree.set_focus(None);
        self.tree.set_focus(Some(node));
        let len = self
            .tree
            .text_edit(node)
            .unwrap()
            .draft()
            .encode_utf16()
            .count();
        let _ = self.tree.set_text_selection_utf16(node, [0, len]);
        self.send(InputEvent::TextCommit(text.into()));
    }

    fn value(&self, field: &str) -> &UiValue {
        self.store
            .public_value(self.mount.state_path(None, "sample_view").unwrap())
            .unwrap()
            .as_object()
            .unwrap()
            .get(field)
            .unwrap()
    }

    fn events(&mut self) -> Vec<ColorPickerEvent> {
        self.picker.drain_events().collect()
    }

    fn material_floats(&self) -> Vec<(f32, f32, [f32; 4])> {
        let mut draw = DrawList::new();
        extract_draw_list(
            &self.tree,
            self.mount.root(),
            &mut TextLayoutCache::new(),
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        draw.commands()
            .iter()
            .filter_map(|command| {
                let DrawCmd::CustomMaterial {
                    material: INK_MATERIAL,
                    payload,
                    ..
                } = command
                else {
                    return None;
                };
                let bytes = draw.material_payload(*payload).unwrap();
                let read =
                    |offset| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
                Some((read(0), read(4), [read(16), read(20), read(24), read(28)]))
            })
            .collect()
    }

    fn eyedropper(&mut self) -> EyedropperRequest {
        self.click("sample");
        let events = self.events();
        let [ColorPickerEvent::EyedropperRequested(request)] = events.as_slice() else {
            panic!("expected an eyedropper request")
        };
        *request
    }
}

#[test]
fn value_session_releases_the_sampling_press_when_the_picker_cancels() {
    let mut skin = Skin::new();
    let surface = skin.mount.root();
    let panel = skin.node("workbench");
    let arm = skin.node("sample");
    let cancel = skin.node("stop");
    skin.picker.detach(&mut skin.tree);
    skin.tree
        .open_presentation(OpenPresentation::surface(
            surface,
            Layer::new(panel, LayerKind::Popover),
        ))
        .unwrap();
    let open = skin.store.path("open");
    let tint = skin.store.path("tint");
    assert!(skin.store.set(open, true.into()));
    assert!(skin.store.set(tint, HDR.into()));

    let tree = &mut skin.tree;
    let store = &mut skin.store;
    let mount = &mut skin.mount;
    let mut session = ColorPickerSession::default();
    session
        .open_value(
            tree,
            store,
            mount,
            ColorPickerPopover::new(surface, panel, panel, open),
            tint,
            HDR,
        )
        .unwrap();
    let device = InputDeviceId::DEFAULT;
    let pointer = PointerId::Mouse;
    let press = PointerPhase::Down(PointerButton::Primary).at(pointer, [700.0, 500.0]);
    for command in [arm, cancel] {
        assert!(tree.trigger(command, &EventKind::Click, ChangeSource::Mouse));
        let batch = store.publish_frame(tree, [&mut *mount]).unwrap();
        for action in batch.actions() {
            assert!(
                session
                    .handle_action(tree, store, mount, action, "ink.channel")
                    .unwrap()
            );
        }
        session.settle_value(tree, store, mount).unwrap();
        if command == arm {
            assert!(session.controller().unwrap().eyedropper_request().is_some());
            assert!(
                !session
                    .pre_dispatch(tree, store, mount, surface, device, &press)
                    .unwrap()
            );
            assert_eq!(session.sampling_contact(), Some((device, pointer)));
            assert!(tree.pointer_capture_for_device(device, pointer).is_some());
        }
    }
    assert!(session.controller().unwrap().eyedropper_request().is_none());
    assert!(session.sampling_contact().is_none());
    assert!(tree.pointer_capture_for_device(device, pointer).is_none());
    assert_eq!(store.get(tint), Some(&HDR.into()));
}

struct ValueSkin {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    session: ColorPickerSession,
    path: fret_data::PathId,
    popover: ColorPickerPopover,
}

impl ValueSkin {
    fn new(configure: impl FnOnce(&mut DataStore, fret_data::PathId)) -> Self {
        let Skin {
            mut tree,
            mut store,
            mut mount,
            picker,
            ..
        } = Skin::new();
        let panel = picker.parts().root();
        picker.detach(&mut tree);
        tree.node_mut(panel)
            .unwrap()
            .edit_style(|style| {
                style.width = Length::Px(400.0);
                style.height = Length::Px(340.0);
            })
            .unwrap();
        let surface = mount.root();
        let mut layer = Layer::new(panel, LayerKind::Popover);
        layer.dismiss_on_backdrop = false;
        tree.open_presentation(OpenPresentation::surface(surface, layer))
            .unwrap();
        let open = store.path("open");
        let path = store.path("tint");
        assert!(store.set(open, true.into()));
        configure(&mut store, path);
        mount.flush(&mut tree, &mut store).unwrap();
        let popover = ColorPickerPopover::new(surface, panel, panel, open);
        let mut session = ColorPickerSession::default();
        session
            .open_value(&mut tree, &mut store, &mount, popover, path, HDR)
            .unwrap();
        Self {
            tree,
            store,
            mount,
            session,
            path,
            popover,
        }
    }

    fn input(
        &mut self,
        device: InputDeviceId,
        event: InputEvent,
        sample: impl FnOnce(&UiTree, NodeId, [f32; 2]) -> Option<Color>,
    ) -> InputResponse {
        self.routed_input(device, event, None, sample)
    }

    fn routed_input(
        &mut self,
        device: InputDeviceId,
        event: InputEvent,
        sequence: Option<u64>,
        sample: impl FnOnce(&UiTree, NodeId, [f32; 2]) -> Option<Color>,
    ) -> InputResponse {
        let root = self.mount.root();
        assert!(
            !self
                .session
                .pre_dispatch(
                    &mut self.tree,
                    &mut self.store,
                    &self.mount,
                    root,
                    device,
                    &event
                )
                .unwrap()
        );
        let options =
            PointerDispatchOptions::default().with(|options| options.device = Some(device));
        let mut response = if let Some(sequence) = sequence {
            self.tree.dispatch_with_pointer_sequence(
                root,
                event.clone(),
                Default::default(),
                options,
                PointerSequenceKey {
                    device,
                    pointer: PointerId::Mouse,
                    button: PointerButton::Primary,
                    sequence: PhysicalSequenceId(sequence),
                },
            )
        } else {
            self.tree.dispatch_with_pointer_options(
                root,
                event.clone(),
                Default::default(),
                options,
            )
        };
        self.session
            .handle_input(
                &mut self.tree,
                &mut self.store,
                root,
                &event,
                &mut response,
                sample,
            )
            .unwrap();
        response
    }

    fn picker(&self) -> &ColorPickerController {
        self.session.controller().unwrap()
    }
}

#[test]
fn stale_release_does_not_finish_the_next_eyedropper_press() {
    let mut ui = ValueSkin::new(|store, path| assert!(store.set(path, HDR.into())));
    let device = InputDeviceId::DEFAULT;
    let point = [700.0, 500.0];
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    let up = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point);
    for sequence in [10, 11] {
        let button = ui.mount.named_node("sample").unwrap();
        assert!(ui.tree.trigger_for_seat(
            button,
            &EventKind::Click,
            ChangeSource::Mouse,
            SeatId::PRIMARY
        ));
        let batch = ui
            .store
            .publish_frame(&mut ui.tree, [&mut ui.mount])
            .unwrap();
        assert!(
            ui.session
                .handle_action(
                    &mut ui.tree,
                    &mut ui.store,
                    &ui.mount,
                    &batch.actions()[0],
                    "ink.channel"
                )
                .unwrap()
        );
        let request = ui.picker().eyedropper_request().unwrap();
        ui.routed_input(
            device,
            down.clone(),
            Some(sequence),
            |_, _, _| unreachable!(),
        );
        assert_eq!(
            ui.session.sampling_contact(),
            Some((device, PointerId::Mouse))
        );
        if sequence == 11 {
            let stale = ui.routed_input(device, up.clone(), Some(10), |_, _, _| unreachable!());
            assert!(stale.suppressed);
            assert_eq!(ui.picker().eyedropper_request(), Some(request));
            assert_eq!(
                ui.session.sampling_contact(),
                Some((device, PointerId::Mouse))
            );
            for (ime, suppressed) in [(true, false), (false, true)] {
                let mut response = InputResponse::default();
                response.ime_owned = ime;
                response.suppressed = suppressed;
                ui.session
                    .handle_input(
                        &mut ui.tree,
                        &mut ui.store,
                        ui.mount.root(),
                        &InputEvent::Cancel {
                            seat: SeatId::PRIMARY,
                            device: ActiveInputDevice::Gamepad,
                        },
                        &mut response,
                        |_, _, _| unreachable!(),
                    )
                    .unwrap();
                assert_eq!(ui.picker().eyedropper_request(), Some(request));
                assert_eq!(
                    ui.session.sampling_contact(),
                    Some((device, PointerId::Mouse))
                );
            }
        }
        assert!(
            ui.routed_input(device, up.clone(), Some(sequence), |_, _, _| (sequence
                == 11)
                .then_some(Color::WHITE))
                .consumed
        );
        assert!(ui.session.sampling_contact().is_none());
        ui.session
            .apply_value_edits(&mut ui.tree, &mut ui.store)
            .unwrap();
    }
    assert_eq!(
        ui.store.get(ui.path),
        Some(
            &Color {
                a: HDR.a,
                ..Color::WHITE
            }
            .into()
        )
    );
}

#[test]
fn stale_move_and_release_cannot_edit_the_next_track_preview() {
    let mut ui = ValueSkin::new(|store, path| assert!(store.set(path, HDR.into())));
    let device = InputDeviceId::DEFAULT;
    let bounds = ui
        .tree
        .visual_bounds(ui.mount.named_node("sheet").unwrap())
        .unwrap();
    let point = |x| [bounds.x + bounds.width * x, bounds.y + bounds.height * 0.7];
    let send = |ui: &mut ValueSkin, sequence, phase: PointerPhase, x| {
        let response = ui.routed_input(
            device,
            phase.at(PointerId::Mouse, point(x)),
            Some(sequence),
            |_, _, _| unreachable!(),
        );
        ui.session
            .apply_value_edits(&mut ui.tree, &mut ui.store)
            .unwrap();
        response
    };
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    send(&mut ui, 1, down, 0.2);
    send(&mut ui, 1, up, 0.2);
    send(&mut ui, 2, down, 0.5);
    let preview = ui.picker().picker().linear();
    let revision = ui.store.revision(ui.path);
    for phase in [PointerPhase::Move([1.0, 0.0]), up] {
        assert!(send(&mut ui, 1, phase, 0.9).suppressed);
        assert!(ui.picker().is_previewing());
        assert_eq!(ui.picker().picker().linear(), preview);
        assert_eq!(ui.store.revision(ui.path), revision);
        assert_eq!(ui.store.get(ui.path), Some(&preview.into()));
    }
    assert!(send(&mut ui, 2, up, 0.8).consumed);
    assert!(!ui.picker().is_previewing());
    assert_ne!(ui.picker().picker().linear(), preview);
}

#[test]
fn filtered_cancel_preserves_color_drag_and_armed_eyedropper() {
    let mut skin = Skin::new();
    let point = skin.point(skin.node("sheet"), 0.6, 0.7);
    let cancel = InputEvent::Cancel {
        seat: SeatId::PRIMARY,
        device: ActiveInputDevice::Gamepad,
    };
    for sampling in [false, true] {
        let request = if sampling {
            Some(skin.eyedropper())
        } else {
            skin.pointer(PointerPhase::Down(PointerButton::Primary), point);
            skin.events();
            None
        };
        let preview = skin.color();
        for (ime, suppressed) in [(true, false), (false, true)] {
            let mut response = InputResponse::default();
            response.ime_owned = ime;
            response.suppressed = suppressed;
            skin.picker
                .handle_input(
                    &mut skin.tree,
                    &mut skin.store,
                    skin.mount.root(),
                    &cancel,
                    &mut response,
                )
                .unwrap();
            assert_eq!(skin.color(), preview);
            assert_eq!(skin.picker.eyedropper_request(), request);
            assert!(skin.picker.is_previewing());
            assert!(skin.events().is_empty());
        }
        skin.send(cancel.clone());
        assert!(!skin.picker.is_previewing());
        assert_eq!(skin.events().len(), 1);
    }
}

#[test]
fn value_cancel_restores_the_exact_non_color_baseline() {
    for baseline in [UiValue::Null, UiValue::Bool(false)] {
        let mut ui = ValueSkin::new(|store, path| assert!(store.set(path, HDR.into())));
        assert!(ui.store.set(ui.path, baseline.clone()));
        ui.session
            .apply_value_edits(&mut ui.tree, &mut ui.store)
            .unwrap();
        let bounds = ui
            .tree
            .visual_bounds(ui.mount.named_node("sheet").unwrap())
            .unwrap();
        let point = [
            bounds.x + bounds.width * 0.7,
            bounds.y + bounds.height * 0.7,
        ];
        let id = PointerId::Mouse;
        ui.input(
            InputDeviceId::DEFAULT,
            PointerPhase::Down(PointerButton::Primary).at(id, point),
            |_, _, _| unreachable!(),
        );
        ui.session
            .apply_value_edits(&mut ui.tree, &mut ui.store)
            .unwrap();
        assert!(ui.store.get(ui.path).unwrap().as_color().is_some());
        ui.input(
            InputDeviceId::DEFAULT,
            InputEvent::PointerCancel { id },
            |_, _, _| unreachable!(),
        );
        ui.session
            .apply_value_edits(&mut ui.tree, &mut ui.store)
            .unwrap();
        assert_eq!(ui.store.get(ui.path), Some(&baseline));
    }
}

#[test]
fn value_eyedropper_leaves_another_seats_outside_click_available() {
    let mut ui = ValueSkin::new(|store, path| assert!(store.set(path, HDR.into())));
    let surface = ui.mount.root();
    let outside = ui.tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.position = Position::Absolute;
            style.inset.start = Length::Px(650.0);
            style.inset.top = Length::Px(450.0);
            style.width = Length::Px(80.0);
            style.height = Length::Px(40.0);
        }),
    );
    ui.tree.append_child(surface, outside).unwrap();
    ui.tree
        .layout(LayoutPass::new(ViewportMetrics::new([800.0, 600.0])));
    let button = ui.mount.named_node("sample").unwrap();
    let seat = SeatId(7);
    let owner = InputDeviceId(7);
    let other = InputDeviceId(8);
    ui.tree.set_pointer_device_seat(owner, seat);
    assert!(
        ui.tree
            .trigger_for_seat(button, &EventKind::Click, ChangeSource::Mouse, seat)
    );
    let batch = ui
        .store
        .publish_frame(&mut ui.tree, [&mut ui.mount])
        .unwrap();
    assert_eq!(batch.actions().len(), 1);
    assert!(
        ui.session
            .handle_action(
                &mut ui.tree,
                &mut ui.store,
                &ui.mount,
                &batch.actions()[0],
                "ink.channel"
            )
            .unwrap()
    );
    assert!(ui.picker().eyedropper_request().is_some());

    let bounds = ui.tree.visual_bounds(outside).unwrap();
    let point = [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ];
    assert_eq!(ui.tree.hit_test(surface, point), Some(outside));
    let pointer = PointerId::Mouse;
    let down = PointerPhase::Down(PointerButton::Primary).at(pointer, point);
    let up = PointerPhase::Up(PointerButton::Primary).at(pointer, point);
    assert_eq!(
        ui.input(other, down.clone(), |_, _, _| unreachable!())
            .target,
        Some(outside)
    );
    assert!(ui.session.sampling_contact().is_none());
    assert_eq!(
        ui.input(other, up.clone(), |_, _, _| unreachable!()).target,
        Some(outside)
    );
    assert_eq!(ui.store.get(ui.path).and_then(UiValue::as_color), Some(HDR));
    assert!(ui.picker().eyedropper_request().is_some());

    ui.input(owner, down, |_, _, _| unreachable!());
    assert_eq!(ui.session.sampling_contact(), Some((owner, pointer)));
    assert!(ui.input(owner, up, |_, _, _| Some(Color::WHITE)).consumed);
    ui.session
        .apply_value_edits(&mut ui.tree, &mut ui.store)
        .unwrap();
    let sampled = Color {
        a: HDR.a,
        ..Color::WHITE
    };
    assert_eq!(
        ui.store.get(ui.path).and_then(UiValue::as_color),
        Some(sampled)
    );
    assert_eq!(ui.picker().picker().recent_swatches(), [sampled]);
}

#[test]
fn value_cancel_and_retire_preserve_authoritative_store_writes() {
    let external = Color::from_linear(0.2, 0.3, 0.4, 0.9);
    for (retire, external_write) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut ui = ValueSkin::new(|store, path| assert!(store.set(path, HDR.into())));
        let plane = ui.mount.named_node("sheet").unwrap();
        let bounds = ui.tree.visual_bounds(plane).unwrap();
        let point = [
            bounds.x + bounds.width * 0.7,
            bounds.y + bounds.height * 0.7,
        ];
        let device = InputDeviceId::DEFAULT;
        let id = PointerId::Mouse;
        ui.input(
            device,
            PointerPhase::Down(PointerButton::Primary).at(id, point),
            |_, _, _| unreachable!(),
        );
        ui.session
            .apply_value_edits(&mut ui.tree, &mut ui.store)
            .unwrap();
        assert!(ui.picker().is_previewing());
        assert_ne!(ui.store.get(ui.path).and_then(UiValue::as_color), Some(HDR));
        if external_write {
            assert!(ui.store.set(ui.path, external.into()));
        }
        if retire {
            ui.session
                .retire_value(&mut ui.tree, &mut ui.store)
                .unwrap();
            assert!(ui.session.controller().is_none());
            ui.session
                .open_value(
                    &mut ui.tree,
                    &mut ui.store,
                    &ui.mount,
                    ui.popover,
                    ui.path,
                    HDR,
                )
                .unwrap();
        } else {
            ui.input(
                device,
                InputEvent::PointerCancel { id },
                |_, _, _| unreachable!(),
            );
            ui.session
                .apply_value_edits(&mut ui.tree, &mut ui.store)
                .unwrap();
        }
        let authoritative = if external_write { external } else { HDR };
        assert_eq!(
            ui.store.get(ui.path).and_then(UiValue::as_color),
            Some(authoritative)
        );
        assert_eq!(ui.picker().picker().linear(), authoritative);
        assert!(!ui.picker().is_previewing());
        assert!(ui.picker().picker().recent_swatches().is_empty());
    }
}

#[test]
fn value_commit_requires_color_readback_before_recording_recent() {
    use fret_data::expr::CompiledExpr;

    for computed in [true, false] {
        let mut ui = ValueSkin::new(|store, path| {
            if computed {
                let source = store.path("authoritative_tint");
                assert!(store.set(source, HDR.into()));
                store
                    .replace_computed([(path, Some(CompiledExpr::Direct(source)))])
                    .unwrap();
            } else {
                assert!(store.set(path, HDR.into()));
            }
        });
        let alpha = ui.mount.named_node("opacity").unwrap();
        let request = SemanticActionRequest::new(&ui.tree, alpha, A::SET_VALUE, Some(0.25));
        assert!(
            ui.session
                .dispatch_semantic(&mut ui.tree, &mut ui.store, ui.mount.root(), request)
                .unwrap()
        );
        let result = ui.session.apply_value_edits(&mut ui.tree, &mut ui.store);
        let desired = Color { a: 0.25, ..HDR };
        if computed {
            assert!(matches!(result, Err(ColorSkinError::ValueBinding)));
            assert_eq!(ui.picker().picker().linear(), HDR);
            assert_eq!(ui.store.get(ui.path).and_then(UiValue::as_color), Some(HDR));
            assert!(ui.picker().picker().recent_swatches().is_empty());
        } else {
            result.unwrap();
            assert_eq!(ui.picker().picker().linear(), desired);
            assert_eq!(
                ui.store.get(ui.path).and_then(UiValue::as_color),
                Some(desired)
            );
            assert_eq!(ui.picker().picker().recent_swatches(), [desired]);
        }
    }
}

fn studio_pair() -> (UiTree, DataStore, MountedBundle) {
    let tags = [ColorPickerParts::STUDIO_TAG];
    let source = r#"@fret(1)
        component Picker() {
            state view: View = {}
            color_picker(picker_view: view) {
                frame as part plane
                frame(w: 120px, h: 24px) as part hue_track
                frame as part alpha_track
            }
        }
        struct View { alpha: Number = 1.0 }
        export component Pair() {
            col {
                Picker &first()
                Picker &second()
            }
        }"#;
    let program = parse_blueprint_with_tags(source, &tags)
        .unwrap()
        .compile(&tags)
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = program
        .mount(&mut tree, &mut store, "Pair", Default::default())
        .unwrap();
    (tree, store, mount)
}

#[test]
fn studio_sessions_route_a_shared_channel_action_to_its_source_picker() {
    let (mut tree, mut store, mut mount) = studio_pair();
    let action_name = "shared.channel";
    let action = store.action_interner_mut().intern(action_name);
    let open = store.path("open");
    assert!(store.set(open, true.into()));
    let [first, second] = ["first", "second"].map(|name| mount.named_node(name).unwrap());
    let mut attach = |root, path| {
        let mut session = ColorPickerSession::default();
        let path = store.path(path);
        assert!(store.set(path, HDR.into()));
        session
            .open_value(
                &mut tree,
                &mut store,
                &mount,
                ColorPickerPopover::new(root, root, root, open),
                path,
                HDR,
            )
            .unwrap();
        (session, path)
    };
    let (mut left, left_path) = attach(first, "left");
    let (mut right, right_path) = attach(second, "right");

    for (channel, handled) in [
        (UiValue::U64(99), false),
        ("alpha".into(), true),
        (6_u64.into(), true),
    ] {
        let requested = if channel.as_str().is_some() {
            0.25
        } else {
            0.75
        };
        let payload = UiValue::Object(std::sync::Arc::new(
            [
                ("channel".into(), channel),
                ("value".into(), requested.into()),
            ]
            .into(),
        ));
        tree.emit_trigger(
            second,
            action,
            Some(payload),
            ChangeSource::Mouse,
            SeatId::PRIMARY,
        );
        let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
        assert_eq!(batch.actions().len(), 1);
        let published = &batch.actions()[0];
        assert!(
            !left
                .handle_action(&mut tree, &mut store, &mount, published, action_name)
                .unwrap()
        );
        assert_eq!(
            right
                .handle_action(&mut tree, &mut store, &mount, published, action_name)
                .unwrap(),
            handled
        );
        right.apply_value_edits(&mut tree, &mut store).unwrap();
        assert_eq!(store.get(left_path).and_then(UiValue::as_color), Some(HDR));
        let expected = if handled {
            Color {
                a: requested as f32,
                ..HDR
            }
        } else {
            HDR
        };
        assert_eq!(
            store.get(right_path).and_then(UiValue::as_color),
            Some(expected)
        );
    }
    let source = right.part(&tree, &mount, "alpha_track").unwrap();
    let payload = UiValue::Object(std::sync::Arc::new(
        [
            ("channel".into(), "alpha".into()),
            ("value".into(), 0.5.into()),
        ]
        .into(),
    ));
    tree.emit_trigger(
        source,
        action,
        Some(payload),
        ChangeSource::Mouse,
        SeatId::PRIMARY,
    );
    let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let (_, mut actions, _, _) = batch.into_parts();
    let [live] = actions.as_mut_slice() else {
        panic!("expected a channel action")
    };
    let UiAction::Trigger { tx, .. } = live.action else {
        unreachable!()
    };
    live.edit = Some(AuthoredEdit::new(
        fret_core::EditMode::Absolute(0.5.into()),
        EditPhase::Live,
        ChangeReason::Drag,
        tx,
    ));
    assert!(
        right
            .handle_action(&mut tree, &mut store, &mount, live, action_name)
            .unwrap()
    );
    right.apply_value_edits(&mut tree, &mut store).unwrap();
    assert_eq!(
        store.get(right_path).and_then(UiValue::as_color).unwrap().a,
        0.5
    );

    assert!(tree.remove_subtree(source));
    live.edit = Some(live.edit.take().unwrap().with_phase(EditPhase::Cancel));
    assert!(
        !left
            .handle_action(&mut tree, &mut store, &mount, live, action_name)
            .unwrap()
    );
    assert!(
        right
            .handle_action(&mut tree, &mut store, &mount, live, action_name)
            .unwrap()
    );
    right.apply_value_edits(&mut tree, &mut store).unwrap();
    assert_eq!(
        store.get(right_path).and_then(UiValue::as_color).unwrap().a,
        0.75
    );
}

fn studio_channel() -> (ValueSkin, fret_data::frame::PublishedAction) {
    let (mut tree, mut store, mut mount) = studio_pair();
    let action = store.action_interner_mut().intern("ink.channel");
    let open = store.path("open");
    let path = store.path("tint");
    let baseline = Color { a: 0.75, ..HDR };
    assert!(store.set(open, true.into()));
    assert!(store.set(path, baseline.into()));
    let picker = mount.named_node("second").unwrap();
    let popover = ColorPickerPopover::new(picker, picker, picker, open);
    let mut session = ColorPickerSession::default();
    session
        .open_value(&mut tree, &mut store, &mount, popover, path, baseline)
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([800., 600.])));
    let alpha = session.part(&tree, &mount, "alpha_track").unwrap();
    let payload = UiValue::Object(std::sync::Arc::new(
        [
            ("channel".into(), "alpha".into()),
            ("value".into(), 0.5.into()),
        ]
        .into(),
    ));
    tree.emit_trigger(alpha, action, Some(payload), ChangeSource::Mouse, SeatId(1));
    let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let mut published = batch.into_published_actions().pop().unwrap();
    let UiAction::Trigger { tx, .. } = published.action else {
        unreachable!()
    };
    published.edit = Some(AuthoredEdit::new(
        fret_core::EditMode::Absolute(0.5.into()),
        EditPhase::Live,
        ChangeReason::Drag,
        tx,
    ));
    (
        ValueSkin {
            tree,
            store,
            mount,
            session,
            path,
            popover,
        },
        published,
    )
}

impl ValueSkin {
    fn deliver_channel(&mut self, action: &fret_data::frame::PublishedAction) -> bool {
        let handled = self
            .session
            .handle_action(
                &mut self.tree,
                &mut self.store,
                &self.mount,
                action,
                "ink.channel",
            )
            .unwrap();
        self.session
            .apply_value_edits(&mut self.tree, &mut self.store)
            .unwrap();
        handled
    }

    fn assert_alpha(&self, a: f32) {
        let expected = Color { a, ..HDR };
        assert_eq!(self.picker().picker().linear(), expected);
        assert_eq!(
            self.store.get(self.path).and_then(UiValue::as_color),
            Some(expected)
        );
    }
}

#[test]
fn studio_channel_rechecks_the_publishing_seat_and_rolls_back_after_a_modal_opens() {
    for preview in [false, true] {
        let (mut ui, mut action) = studio_channel();
        let root = ui.mount.root();
        if preview {
            let scope = ui.mount.named_node("first").unwrap();
            ui.tree.set_focus_scope(
                scope,
                Some(FocusScope::default().with(|scope| scope.trap = true)),
            );
            ui.tree
                .set_control_focus_mode(scope, Some(fret_core::FocusMode::All));
            assert!(ui.tree.set_focus_for_seat(root, SeatId::PRIMARY, scope));
            assert!(ui.deliver_channel(&action));
            ui.assert_alpha(0.5);
        }
        action.edit = Some(action.edit.take().unwrap().with_phase(EditPhase::Commit));
        let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        ui.tree
            .open_presentation(OpenPresentation::surface(
                root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();
        assert_eq!(ui.deliver_channel(&action), preview);
        ui.assert_alpha(0.75);
        assert!(!ui.picker().is_previewing());
        assert!(ui.picker().picker().recent_swatches().is_empty());
    }
}

#[test]
fn live_studio_alpha_excludes_other_seats_rail_edits_until_cancel() {
    let (mut ui, mut action) = studio_channel();
    assert!(ui.deliver_channel(&action));
    ui.assert_alpha(0.5);
    let root = ui.mount.root();
    let hue = ui.session.part(&ui.tree, &ui.mount, "hue_track").unwrap();
    let seat = SeatId(2);
    let device = InputDeviceId(42);
    ui.tree.set_pointer_device_seat(device, seat);
    assert!(ui.tree.set_focus_for_seat(root, seat, hue));
    let response = ui.input(
        device,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Right), Default::default()),
            repeat: false,
        },
        |_, _, _| None,
    );
    assert_eq!(response.seat, seat);
    assert_eq!(ui.tree.input_control_key(), Some(hue));
    let request = SemanticActionRequest::new(&ui.tree, hue, A::SET_VALUE, Some(120.));
    let adjust = |ui: &mut ValueSkin| {
        ui.tree.with_input_origin(root, seat, |tree| {
            ui.session
                .dispatch_semantic(tree, &mut ui.store, root, request)
                .unwrap()
        })
    };
    assert!(!adjust(&mut ui));
    let bounds = ui.tree.visual_bounds(hue).unwrap();
    let point = [bounds.x + 60., bounds.y + 12.];
    let response = ui.input(
        device,
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point,
        },
        |_, _, _| None,
    );
    assert_eq!(response.target, Some(hue));
    ui.input(
        device,
        InputEvent::PointerUp {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point,
        },
        |_, _, _| None,
    );
    assert!(!ui.picker().has_pending_events());
    ui.session
        .apply_value_edits(&mut ui.tree, &mut ui.store)
        .unwrap();
    ui.assert_alpha(0.5);
    action.edit = Some(action.edit.take().unwrap().with_phase(EditPhase::Cancel));
    assert!(ui.deliver_channel(&action));
    ui.assert_alpha(0.75);
    assert!(!ui.picker().is_previewing());
    assert!(ui.picker().picker().recent_swatches().is_empty());
    assert!(adjust(&mut ui));
}

const DOCUMENT: DocumentId = DocumentId(1);

struct Tint(Color, Option<f32>);

impl Tint {
    fn new(color: Color) -> Self {
        Self(color, None)
    }
}

impl UiReflect for Tint {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Owned(fret_schema!("Material"; "tint" => "Tint", FieldKind::Color;))
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        (path == "tint").then_some(self.0.into())
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        let Some(color) = value.as_color().filter(|_| path == "tint") else {
            return false;
        };
        self.0 = color;
        true
    }

    fn try_set_field(
        &mut self,
        path: &str,
        value: UiValue,
    ) -> Result<(), fret_data::FieldRejection> {
        if self
            .1
            .is_some_and(|limit| value.as_color().is_some_and(|color| color.r > limit))
        {
            return Err(fret_data::FieldRejection::new(
                "tint.red_limit".into(),
                "Reduce the red channel and try again".into(),
            ));
        }
        self.set_field(path, value).then_some(()).ok_or_else(|| {
            fret_data::FieldRejection::new(
                "tint.unavailable".into(),
                "The tint field is unavailable".into(),
            )
        })
    }
}

struct Tints([Tint; 2]);

impl InspectorTargets for Tints {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
        Some(
            self.0
                .get(usize::try_from(target.target.0).ok()?)
                .filter(|_| target.document == DOCUMENT)?,
        )
    }

    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
        Some(
            self.0
                .get_mut(usize::try_from(target.target.0).ok()?)
                .filter(|_| target.document == DOCUMENT)?,
        )
    }
}

#[test]
fn multiselect_validation_keeps_the_working_color_and_allows_a_corrected_commit() {
    let mut skin = Skin::new();
    let baseline = [HDR, Color::from_linear(1.25, 0.6, 0.7, 0.8)];
    let mut targets = Tints([Tint::new(baseline[0]), Tint(baseline[1], Some(2.0))]);
    let mut inspector = InspectorController::default();
    inspector.set_selection(DOCUMENT, [TargetId(0), TargetId(1)]);
    inspector.refresh(&targets);
    let target = inspector
        .capture_color_target("tint", &skin.tree, &skin.mount, skin.picker.parts().root())
        .unwrap();
    let mut history = EditHistory::<DocumentEdit>::default();

    skin.draft("amp", "2");
    skin.key(KeyCode::Enter);
    let rejected_color = Color::from_linear(4.0, 1.0, 0.5, HDR.a);
    assert_eq!(skin.color(), rejected_color);
    let result = skin
        .picker
        .settle_inspector_edits(
            &mut skin.tree,
            &mut skin.store,
            &skin.mount,
            &mut inspector,
            &target,
            &mut HistorySink::new(&mut history, &mut ReflectedSink::new(&mut targets)),
        )
        .unwrap();
    let issue = result.issue.unwrap();
    assert_eq!(issue.code(), "tint.red_limit");
    assert!(result.refresh && !result.changed && !result.closed);
    let draft = inspector.draft("tint", None).unwrap();
    assert_eq!(draft.mode(), &fret_core::EditMode::RelativeDelta(1.0));
    assert_eq!(draft.issue(), Some(&issue));
    assert_eq!(targets.0.each_ref().map(|tint| tint.0), baseline);
    assert_eq!(history.undo_len(), 0);
    assert!(skin.picker.picker().recent_swatches().is_empty());
    assert!(
        !skin
            .picker
            .sync_confirmed_color(&mut skin.tree, &mut skin.store, HDR)
            .unwrap()
    );
    assert_eq!(skin.color(), rejected_color);

    skin.draft("amp", "1.5");
    skin.key(KeyCode::Enter);
    let corrected = baseline.map(|color| {
        let gain = std::f32::consts::SQRT_2;
        Color::from_linear(color.r * gain, color.g * gain, color.b * gain, color.a)
    });
    let result = skin
        .picker
        .settle_inspector_edits(
            &mut skin.tree,
            &mut skin.store,
            &skin.mount,
            &mut inspector,
            &target,
            &mut HistorySink::new(&mut history, &mut ReflectedSink::new(&mut targets)),
        )
        .unwrap();
    assert!(result.changed && result.issue.is_none());
    assert_eq!(targets.0.each_ref().map(|tint| tint.0), corrected);
    assert!(inspector.draft("tint", None).is_none());
    assert_eq!(skin.color(), corrected[0]);
    assert_eq!(skin.picker.picker().recent_swatches(), [corrected[0]]);
    assert_eq!(history.undo_len(), 1);
}

#[test]
fn accepted_alpha_supersedes_the_rejected_exposure_row() {
    let mut skin = Skin::new();
    let mut targets = Tints([Tint(HDR, Some(2.0)), Tint::new(HDR)]);
    let mut inspector = InspectorController::default();
    inspector.set_selection(DOCUMENT, [TargetId(0)]);
    inspector.refresh(&targets);
    let target = inspector
        .capture_color_target("tint", &skin.tree, &skin.mount, skin.picker.parts().root())
        .unwrap();
    let mut history = EditHistory::<DocumentEdit>::default();
    for (editor, value) in [("amp", "2"), ("alpha", "0.25")] {
        skin.draft(editor, value);
        skin.key(KeyCode::Enter);
        let result = skin
            .picker
            .settle_inspector_edits(
                &mut skin.tree,
                &mut skin.store,
                &skin.mount,
                &mut inspector,
                &target,
                &mut HistorySink::new(&mut history, &mut ReflectedSink::new(&mut targets)),
            )
            .unwrap();
        let view = inspector.view();
        let row = &view.sections[0].fields()[0];
        if editor == "amp" {
            let issue = result.issue.unwrap();
            assert_eq!(issue.code(), "tint.red_limit");
            assert_eq!(row.draft().unwrap().issue(), Some(&issue));
        } else {
            assert!(result.changed && result.issue.is_none());
            assert!(row.draft().is_none());
            assert!(
                row.channels()
                    .iter()
                    .all(|channel| channel.draft().is_none())
            );
            let accepted = Color { a: 0.25, ..HDR };
            assert_eq!(
                row.value(),
                &fret_inspector::Consensus::Same(accepted.into())
            );
            assert_eq!(targets.0[0].0, accepted);
            assert_eq!(skin.color(), accepted);
        }
    }
    assert_eq!(history.undo_len(), 1);
}

fn commit_tint_text(
    skin: &mut Skin,
    targets: &mut Tints,
    history: &mut EditHistory<DocumentEdit>,
    (editor, text): (&str, &str),
) -> (ColorEdit, EditReceipt) {
    let mut inspector = InspectorController::default();
    inspector.set_selection(DOCUMENT, [TargetId(0), TargetId(1)]);
    inspector.refresh(targets);
    let target = inspector
        .capture_color_target("tint", &skin.tree, &skin.mount, skin.picker.parts().root())
        .unwrap();
    skin.draft(editor, text);
    skin.key(KeyCode::Enter);
    let events = skin.events();
    let [ColorPickerEvent::Edit(edit)] = events.as_slice() else {
        panic!("expected one color edit from the text commit");
    };
    let edit = *edit;
    assert_eq!(edit.phase(), EditPhase::Commit);
    let mut reflected = ReflectedSink::new(targets);
    let receipt = inspector
        .route_color_edit(
            &target,
            &skin.tree,
            &skin.mount,
            edit,
            &mut HistorySink::new(history, &mut reflected),
        )
        .unwrap()
        .unwrap();
    (edit, receipt)
}

#[test]
fn multiselect_hex_distinguishes_rgb_and_rgba_in_both_lengths() {
    let baseline = [HDR, Color::from_linear(0.7, 2.0, 0.1, 0.8)];
    for (hex, rgb_only) in [
        ("#376", true),
        ("#337766", true),
        ("#376C", false),
        ("#337766CC", false),
    ] {
        let mut skin = Skin::new();
        let mut targets = Tints(baseline.map(Tint::new));
        let mut history = EditHistory::default();
        let (edit, receipt) =
            commit_tint_text(&mut skin, &mut targets, &mut history, ("notation", hex));
        let parsed = Color::from_hex(hex).unwrap();
        assert_eq!(
            edit.kind(),
            if rgb_only {
                ColorEditKind::RgbOnly
            } else {
                ColorEditKind::OneShot
            }
        );
        assert_eq!(receipt.applied().changes().len(), 2);
        assert_eq!(
            targets.0.each_ref().map(|tint| tint.0),
            baseline.map(|color| Color {
                a: if rgb_only { color.a } else { parsed.a },
                ..parsed
            }),
            "{hex}"
        );
        assert_eq!(history.undo_len(), 1);
        assert!(
            history
                .try_undo(|edits| ReflectedSink::new(&mut targets)
                    .apply(edits[0].reversed())
                    .map(drop))
                .unwrap()
        );
        assert_eq!(targets.0.each_ref().map(|tint| tint.0), baseline);
    }
}

#[test]
fn multiselect_rgb_submit_updates_other_targets_when_the_picker_color_matches() {
    let first = Color::from_hex("#33AA66").unwrap();
    let second = Color::from_linear(0.7, 2.0, 0.1, 0.25);
    let mut skin = Skin::new();
    skin.picker
        .replace_color(&mut skin.tree, &mut skin.store, first)
        .unwrap();
    skin.flush();
    assert_eq!(skin.value("hex").as_str(), Some("#33AA66"));
    let mut targets = Tints([first, second].map(Tint::new));
    let mut history = EditHistory::default();

    let (edit, receipt) =
        commit_tint_text(&mut skin, &mut targets, &mut history, ("notation", "#3A6"));
    assert_eq!(edit.kind(), ColorEditKind::RgbOnly);
    assert_eq!((edit.before(), edit.after()), (first, first));
    assert_eq!(receipt.applied().changes().len(), 1);
    assert_eq!(receipt.applied().changes()[0].target().target, TargetId(1));
    assert_eq!(
        targets.0.each_ref().map(|tint| tint.0),
        [
            first,
            Color {
                a: second.a,
                ..first
            }
        ]
    );
    assert_eq!(history.undo_len(), 1);
    assert!(
        history
            .try_undo(|edits| ReflectedSink::new(&mut targets)
                .apply(edits[0].reversed())
                .map(drop))
            .unwrap()
    );
    assert_eq!(targets.0.each_ref().map(|tint| tint.0), [first, second]);
}

#[test]
fn multiselect_alpha_commits_the_displayed_value_and_omits_noop_undo() {
    for text in ["0.25", "0.250"] {
        let first = Color { a: 0.25, ..HDR };
        let second = Color::from_linear(0.7, 2.0, 0.1, 0.8);
        let mut skin = Skin::new();
        skin.picker
            .replace_color(&mut skin.tree, &mut skin.store, first)
            .unwrap();
        skin.flush();
        assert_eq!(
            skin.tree.text_edit(skin.node("alpha")).unwrap().draft(),
            "0.25"
        );
        let mut targets = Tints([first, second].map(Tint::new));
        let mut history = EditHistory::default();

        let (edit, receipt) =
            commit_tint_text(&mut skin, &mut targets, &mut history, ("alpha", text));
        assert_eq!(edit.kind(), ColorEditKind::Alpha { session: false });
        assert_eq!((edit.before(), edit.after()), (first, first));
        assert_eq!(receipt.applied().changes().len(), 1);
        assert_eq!(receipt.applied().changes()[0].target().target, TargetId(1));
        assert_eq!(
            targets.0.each_ref().map(|tint| tint.0),
            [first, Color { a: 0.25, ..second }]
        );
        assert_eq!(history.undo_len(), 1);

        let (_, receipt) = commit_tint_text(&mut skin, &mut targets, &mut history, ("alpha", text));
        assert!(receipt.applied().changes().is_empty());
        assert_eq!(history.undo_len(), 1);
        assert!(
            history
                .try_undo(|edits| ReflectedSink::new(&mut targets)
                    .apply(edits[0].reversed())
                    .map(drop))
                .unwrap()
        );
        assert_eq!(targets.0.each_ref().map(|tint| tint.0), [first, second]);
    }
}

#[test]
fn hdr_reconstructs_linear_rgb_and_keeps_alpha_independent() {
    let mut picker = ColorPicker::new(HDR).unwrap();
    assert_eq!(picker.linear(), HDR);
    let split = picker.exposure();
    assert_eq!(split.base_rgb(), [1.0, 0.25, 0.125]);
    assert_eq!(split.ev(), 1.0);
    assert_eq!(split.linear_rgb(), [2.0, 0.5, 0.25]);
    assert_eq!(EV_SOFT_RANGE, [-8.0, 8.0]);
    assert_eq!(EV_STEP, 0.1);
    picker.set_number(ColorNumber::Exposure, 9.0).unwrap();
    assert_eq!(picker.linear(), Color::from_linear(512.0, 128.0, 64.0, 0.4));
    picker.set_number(ColorNumber::Exposure, -1.0).unwrap();
    assert_eq!(picker.linear(), Color::from_linear(0.5, 0.125, 0.0625, 0.4));
    picker.set_number(ColorNumber::Alpha, 0.25).unwrap();
    assert_eq!(
        picker.linear(),
        Color::from_linear(0.5, 0.125, 0.0625, 0.25)
    );
    assert!(picker.set_number(ColorNumber::Exposure, 1000.0).is_err());
    assert_eq!(picker.exposure().ev(), -1.0);
}

#[test]
fn okhsl_matches_reference_red_and_round_trips_normalized_rgb() {
    let mut picker = ColorPicker::new(Color::from_linear(1.0, 0.0, 0.0, 0.4)).unwrap();
    picker.set_plane(ColorPlane::Okhsl);
    let [hue, saturation, lightness] = picker.coordinates();
    close_to(hue, 29.233_885, 2e-6);
    close_to(saturation, 1.0, 2e-6);
    close_to(lightness, 0.568_084_65, 2e-8);
    for rgb in [
        [0.3, 0.2, 0.7],
        [0.03, 0.2, 0.4],
        [1.0, 0.25, 0.125],
        [0.0; 3],
        [1.0; 3],
        [0.25; 3],
    ] {
        let [r, g, b] = rgb;
        picker
            .replace_color(Color::from_linear(r, g, b, 0.4))
            .unwrap();
        let coordinates = picker.coordinates();
        picker.replace_color(Color::BLACK).unwrap();
        picker.set_coordinates(coordinates).unwrap();
        for (actual, expected) in picker.exposure().linear_rgb().into_iter().zip(rgb) {
            close_to(actual.into(), expected.into(), 5e-7);
        }
    }
}

#[test]
fn keyboard_mode_switches_publish_explicit_pressed_states_in_each_group() {
    let mut skin = Skin::new();
    let modes = ["cone", "perceptual", "raw", "encoded", "bytes"];
    let assert_pressed = |skin: &Skin, plane, readout| {
        for key in modes {
            let semantics = skin.tree.semantic_node(skin.node(key)).unwrap();
            assert_eq!(semantics.role, SemanticsRole::Button);
            assert!(semantics.actions.contains(A::ACTIVATE));
            assert_eq!(
                semantics.pressed,
                Some(key == plane || key == readout),
                "{key}"
            );
        }
        assert_eq!(
            skin.tree.semantic_node(skin.node("other")).unwrap().pressed,
            None
        );
    };
    assert_pressed(&skin, "cone", "raw");
    for (key, plane, readout) in [
        ("perceptual", "perceptual", "raw"),
        ("encoded", "perceptual", "encoded"),
        ("bytes", "perceptual", "bytes"),
        ("cone", "cone", "bytes"),
        ("raw", "cone", "raw"),
    ] {
        assert!(skin.tree.set_focus_in(skin.mount.root(), skin.node(key)));
        skin.key(KeyCode::Enter);
        assert_pressed(&skin, plane, readout);
    }
    assert_eq!(skin.color(), HDR);
}

#[test]
fn independent_skin_preserves_hdr_on_tab_switch_hex_preview_and_close() {
    let mut skin = Skin::new();
    assert_eq!(skin.value("linear").as_color(), Some(HDR));
    assert_eq!(skin.value("ev").as_f64(), Some(1.0));
    assert_eq!(skin.value("hex_sdr_preview").as_bool(), Some(true));
    assert_eq!(
        skin.tree.style(skin.node("warning")).unwrap().display_mode,
        DisplayMode::Auto
    );
    let initial_material = skin.material_floats();
    let hue = |skin: &Skin| skin.picker.picker().coordinates()[0] as f32;
    assert!(initial_material.contains(&(0.0, hue(&skin), [1.0, 0.25, 0.125, 0.4])));

    let path = skin.store.find_path("ink_material").unwrap();
    let generation = skin
        .store
        .material_registry_mut()
        .register(INK_MATERIAL, ink_material(path).layout().clone())
        .unwrap();
    assert!(skin.material_floats().is_empty());
    skin.flush();
    assert!(skin.material_floats().is_empty());
    assert!(
        skin.store
            .set_registered_material(path, INK_MATERIAL, generation)
            .unwrap()
    );
    skin.flush();
    assert_eq!(skin.material_floats(), initial_material);

    skin.click("perceptual");
    assert_eq!(skin.picker.picker().plane(), ColorPlane::Okhsl);
    assert!(
        skin.material_floats()
            .contains(&(1.0, hue(&skin), [1.0, 0.25, 0.125, 0.4]))
    );
    assert!(
        skin.material_floats()
            .contains(&(2.0, 0.0, [1.0, 0.25, 0.125, 0.4]))
    );
    skin.click("encoded");
    assert_eq!(skin.picker.picker().readout(), ColorReadout::Srgb);
    close_to(skin.picker.picker().rgb_readout()[1], 0.735_356_98, 2e-8);
    skin.click("bytes");
    let shown = skin.value("hex").as_str().unwrap().to_owned();
    skin.draft("notation", &shown.to_lowercase());
    skin.key(KeyCode::Enter);
    assert_eq!(skin.color(), HDR);
    skin.draft("notation", "#121212");
    skin.click("raw");
    assert_eq!(skin.color(), HDR);
    skin.click("bytes");
    skin.draft("notation", "#GGGGGG");
    skin.key(KeyCode::Enter);
    let hex = skin.node("notation");
    assert!(skin.tree.pseudo_state(hex).contains(PseudoState::INVALID));
    assert_eq!(skin.tree.text_edit(hex).unwrap().draft(), "#GGGGGG");
    skin.draft("notation", "#223344");
    skin.click("dismiss");
    assert_eq!(skin.color(), HDR);
    assert_eq!(skin.value("open").as_bool(), Some(false));
    assert!(skin.material_floats().is_empty());
    assert_eq!(skin.events(), [ColorPickerEvent::Closed]);
    skin.picker.open(&mut skin.tree, &mut skin.store).unwrap();
    skin.flush();
    assert_eq!(skin.value("hex").as_str(), Some(shown.as_str()));
    assert!(!skin.tree.pseudo_state(hex).contains(PseudoState::INVALID));
    assert!(
        skin.material_floats()
            .contains(&(1.0, hue(&skin), [1.0, 0.25, 0.125, 0.4]))
    );
}

#[test]
fn color_tracks_publish_slider_state_and_route_fine_steps_and_semantic_edits() {
    let mut skin = Skin::new();
    let root = skin.mount.root();
    let actions = A::INCREMENT | A::DECREMENT | A::SET_VALUE;
    for (key, number, [min, max], step) in [
        ("spectrum", ColorNumber::Hue, [0.0, 360.0], 1.0),
        ("opacity", ColorNumber::Alpha, [0.0, 1.0], 0.01),
        ("light_power", ColorNumber::Exposure, EV_SOFT_RANGE, EV_STEP),
    ] {
        let track = skin.node(key);
        let sem = skin.tree.semantic_node(track).unwrap();
        assert_eq!(sem.role, SemanticsRole::Slider);
        assert!(sem.actions.contains(actions));
        let numeric = sem.numeric.unwrap();
        assert_eq!(
            [numeric.min(), numeric.max(), numeric.step()],
            [min, max, step]
        );
        assert_eq!(numeric.value(), skin.picker.picker().number(number));
        assert!(skin.tree.set_focus_in(root, track));
        let response = skin.send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Arrow(NavDirection::Right),
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        });
        assert!(response.consumed);
        let updated = skin.tree.semantic_node(track).unwrap().numeric.unwrap();
        close_to(updated.value(), numeric.value() + step * 0.1, 2e-6);
    }

    let alpha = skin.node("opacity");
    let _ = skin.events();
    for (action, value, expected) in [
        (A::SET_VALUE, Some(0.6), 0.6),
        (A::INCREMENT, None, 0.61),
        (A::DECREMENT, Some(0.6), 0.6),
    ] {
        let request = SemanticActionRequest::new(&skin.tree, alpha, action, value);
        assert!(
            skin.picker
                .dispatch_semantic(&mut skin.tree, &mut skin.store, root, request)
                .unwrap()
        );
        let current = skin.tree.semantic_node(alpha).unwrap().numeric.unwrap();
        close_to(current.value(), expected, 1e-7);
        assert!(matches!(
            skin.events().as_slice(),
            [ColorPickerEvent::Edit(edit)] if edit.phase() == EditPhase::Commit
        ));
    }
    let mut stale = SemanticActionRequest::new(&skin.tree, alpha, A::SET_VALUE, Some(0.9));
    stale = SemanticActionRequest::from_parts(
        stale.target(),
        stale.action(),
        stale.semantics_id().wrapping_add(1),
        stale.numeric(),
    );
    assert!(
        !skin
            .picker
            .dispatch_semantic(&mut skin.tree, &mut skin.store, root, stale)
            .unwrap()
    );
    skin.picker.close(&mut skin.tree, &mut skin.store).unwrap();
    assert!(
        !skin
            .tree
            .semantic_node(alpha)
            .is_some_and(|sem| sem.role == SemanticsRole::Slider)
    );
}

#[test]
fn color_plane_exposes_independent_numeric_axes_and_commits_each_adjustment_once() {
    let mut skin = Skin::new();
    assert!(skin.mount.check_ownership(&skin.tree).next().is_none());
    let root = skin.mount.root();
    let plane = skin.node("sheet");
    assert_ne!(
        skin.tree.semantic_node(plane).unwrap().role,
        SemanticsRole::Slider
    );
    let find_axis = |label| {
        skin.tree
            .children(plane)
            .iter()
            .copied()
            .find(|&node| {
                skin.tree
                    .semantic_node(node)
                    .is_some_and(|node| node.label.as_deref() == Some(label))
            })
            .unwrap()
    };
    let saturation = find_axis("Saturation");
    let value = find_axis("Value");
    assert_ne!(
        skin.tree.semantics_id(saturation),
        skin.tree.semantics_id(value)
    );
    let _ = skin.events();
    let numeric = |tree: &UiTree, node| {
        let semantics = tree.semantic_node(node).unwrap();
        assert_eq!(semantics.role, SemanticsRole::SpinButton);
        assert!(
            semantics
                .actions
                .contains(A::SET_VALUE | A::INCREMENT | A::DECREMENT)
        );
        let numeric = semantics.numeric.unwrap();
        assert_eq!(
            [numeric.min(), numeric.max(), numeric.step()],
            [0.0, 1.0, 0.01]
        );
        numeric.value()
    };
    for (axis, unchanged, action, proposed, expected) in [
        (saturation, value, A::SET_VALUE, Some(0.4), 0.4),
        (value, saturation, A::SET_VALUE, Some(0.6), 0.6),
        (saturation, value, A::INCREMENT, None, 0.41),
        (value, saturation, A::DECREMENT, None, 0.59),
    ] {
        let before = skin.color();
        let other = numeric(&skin.tree, unchanged);
        let request = SemanticActionRequest::new(&skin.tree, axis, action, proposed);
        assert!(
            skin.picker
                .dispatch_semantic(&mut skin.tree, &mut skin.store, root, request)
                .unwrap()
        );
        close_to(numeric(&skin.tree, axis), expected, 1e-6);
        close_to(numeric(&skin.tree, unchanged), other, 1e-6);
        let events = skin.events();
        let [ColorPickerEvent::Edit(receipt)] = events.as_slice() else {
            panic!("expected one color edit receipt");
        };
        assert_eq!(receipt.phase(), EditPhase::Commit);
        assert_eq!((receipt.before(), receipt.after()), (before, skin.color()));
        assert_eq!(receipt.after().a, before.a);
    }
    skin.click("perceptual");
    assert_eq!(
        skin.tree.semantic_node(value).unwrap().label.as_deref(),
        Some("Lightness")
    );
    let stale = SemanticActionRequest::new(&skin.tree, value, A::SET_VALUE, Some(0.7));
    skin.picker.close(&mut skin.tree, &mut skin.store).unwrap();
    skin.picker.open(&mut skin.tree, &mut skin.store).unwrap();
    assert!(
        !skin
            .picker
            .dispatch_semantic(&mut skin.tree, &mut skin.store, root, stale)
            .unwrap()
    );
}

#[test]
fn interactive_viewport_plane_claims_focused_arrow_keys_in_both_color_spaces() {
    let plane_header = "stack &sheet(";
    assert_eq!(SKIN.matches(plane_header).count(), 1);
    let source = SKIN.replacen(plane_header, "viewport &sheet(interactive: true, ", 1);
    let mut skin = Skin::with_source(&source);
    let root = skin.mount.root();
    let plane = skin.node("sheet");
    assert_eq!(skin.mount.part(plane), Some("plane"));
    assert!(matches!(
        skin.tree.kind(plane),
        Some(NodeKind::Viewport {
            interactive: true,
            ..
        })
    ));
    for mode in ["cone", "perceptual"] {
        skin.click(mode);
        assert!(skin.tree.set_focus_in(root, plane));
        let [_, saturation, tone] = skin.picker.picker().coordinates();
        skin.key(KeyCode::Arrow(NavDirection::Left));
        assert_eq!(skin.tree.input_control_key(), Some(plane));
        let [_, new_saturation, _] = skin.picker.picker().coordinates();
        close_to(new_saturation, saturation - 0.01, 1e-5);
        skin.key(KeyCode::Arrow(NavDirection::Down));
        assert_eq!(skin.tree.input_control_key(), Some(plane));
        let [_, _, new_tone] = skin.picker.picker().coordinates();
        close_to(new_tone, tone - 0.01, 1e-5);
    }
}

#[test]
fn color_tracks_use_the_originating_seat_inside_local_traps_and_respect_global_modals() {
    let source = SKIN.replace(
        "stack &sheet(",
        r#"col &local_scope { button &local_action(value: "Local") }
            stack &sheet("#,
    );
    let mut skin = Skin::with_source(&source);
    let root = skin.mount.root();
    let seat = SeatId(1);
    let device = InputDeviceId(41);
    skin.tree.set_pointer_device_seat(device, seat);
    skin.tree.set_focus_scope(
        skin.node("local_scope"),
        Some(FocusScope::default().with(|scope| scope.trap = true)),
    );
    let local = skin.node("local_action");
    assert!(skin.tree.set_focus_for_seat(root, SeatId::PRIMARY, local));
    let left = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Left), Default::default()),
        repeat: false,
    };
    for (key, channel, step) in [
        ("sheet", ColorNumber::Saturation, 0.01),
        ("spectrum", ColorNumber::Hue, 1.0),
        ("light_power", ColorNumber::Exposure, EV_STEP),
        ("opacity", ColorNumber::Alpha, 0.01),
    ] {
        let track = skin.node(key);
        assert!(skin.tree.set_focus_for_seat(root, seat, track));
        let before = skin.picker.picker().number(channel);
        let response = skin.send_from(left.clone(), Some(device));
        assert_eq!(response.seat, seat);
        assert_eq!(skin.tree.input_control_key(), Some(track));
        assert_eq!(skin.tree.focused(), Some(local));
        close_to(skin.picker.picker().number(channel), before - step, 1e-5);
        assert!(matches!(
            skin.events().as_slice(),
            [ColorPickerEvent::Edit(edit)] if edit.phase() == EditPhase::Commit
        ));
    }

    let alpha = skin.node("opacity");
    let increment = SemanticActionRequest::new(&skin.tree, alpha, A::INCREMENT, None);
    let adjust = |skin: &mut Skin, seat| {
        skin.tree.with_input_origin(root, seat, |tree| {
            skin.picker
                .dispatch_semantic(tree, &mut skin.store, root, increment)
                .unwrap()
        })
    };
    assert!(!adjust(&mut skin, SeatId::PRIMARY));
    let before = skin.color();
    assert!(adjust(&mut skin, seat));
    close_to(skin.color().a.into(), f64::from(before.a) + 0.01, 1e-6);
    assert_eq!(skin.events().len(), 1);

    let modal = skin.tree.spawn(NodeKind::Box, NodeStyle::default());
    skin.tree
        .open_presentation(OpenPresentation::surface(
            root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    let before = skin.color();
    assert_eq!(skin.send_from(left, Some(device)).seat, seat);
    assert!(!adjust(&mut skin, seat));
    assert_eq!(skin.color(), before);
    assert!(skin.events().is_empty());
}

#[test]
fn secondary_seat_can_explicitly_commit_unchanged_alpha() {
    let mut skin = Skin::new();
    let root = skin.mount.root();
    let seat = SeatId(1);
    let device = InputDeviceId(41);
    skin.tree.set_pointer_device_seat(device, seat);
    let editor = skin.node("alpha");
    assert!(skin.tree.set_focus_for_seat(root, seat, editor));
    let response = skin.send_from(
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
            repeat: false,
        },
        Some(device),
    );
    assert_eq!(response.seat, seat);
    let events = skin.events();
    let [ColorPickerEvent::Edit(edit)] = events.as_slice() else {
        panic!("expected one explicit alpha edit");
    };
    assert_eq!(edit.phase(), EditPhase::Commit);
    assert_eq!(edit.kind(), ColorEditKind::Alpha { session: false });
    assert_eq!(edit.before(), edit.after());
}

#[test]
fn independent_skin_captures_plane_and_tracks_and_commits_keyboard_numbers() {
    let mut skin = Skin::new();
    let plane = skin.node("sheet");
    let middle = skin.point(plane, 0.5, 0.5);
    assert!(
        skin.pointer(PointerPhase::Down(PointerButton::Primary), middle)
            .consumed
    );
    assert_eq!(
        skin.tree
            .pointer_capture(PointerId::Mouse)
            .unwrap()
            .target(),
        plane
    );
    close_to(skin.color().r.into(), 0.428_082_3, 1e-6);
    assert_eq!(skin.color().a, 0.4);
    skin.key(KeyCode::Escape);
    assert_eq!(skin.color(), HDR);
    assert!(skin.tree.pointer_capture(PointerId::Mouse).is_none());
    let events = skin.events();
    let [
        ColorPickerEvent::Edit(begin),
        ColorPickerEvent::Edit(live),
        ColorPickerEvent::Edit(cancel),
    ] = events.as_slice()
    else {
        panic!("expected one aborted gesture")
    };
    assert_eq!(
        [begin.phase(), live.phase(), cancel.phase()],
        [EditPhase::Begin, EditPhase::Live, EditPhase::Cancel]
    );
    assert_eq!(begin.tx(), live.tx());
    assert_eq!(begin.tx(), cancel.tx());
    assert_eq!(cancel.after(), HDR);

    skin.click("perceptual");
    skin.pointer(PointerPhase::Down(PointerButton::Primary), middle);
    skin.pointer(PointerPhase::Up(PointerButton::Primary), [middle[0], -20.0]);
    assert_eq!(skin.color(), Color::from_linear(2.0, 2.0, 2.0, 0.4));
    let edits = skin.events();
    assert!(matches!(
        edits.last(),
        Some(ColorPickerEvent::Edit(edit)) if edit.phase() == EditPhase::Commit && edit.before() == HDR
    ));
    let alpha = skin.node("opacity");
    skin.tree.set_focus(Some(alpha));
    skin.key(KeyCode::Home);
    assert_eq!(skin.color(), Color::from_linear(2.0, 2.0, 2.0, 0.0));
    let hue = skin.node("spectrum");
    skin.tree.set_focus(Some(hue));
    let previous = skin.picker.picker().number(ColorNumber::Hue);
    skin.key(KeyCode::Arrow(NavDirection::Right));
    close_to(
        skin.picker.picker().number(ColorNumber::Hue),
        previous + 1.0,
        1e-9,
    );

    skin.draft("amp", "1.5");
    skin.key(KeyCode::Enter);
    close_to(skin.color().r.into(), 2.0_f64.powf(1.5), 2e-7);
    assert_eq!(skin.color().a, 0.0);
    let ev = skin.node("light_power");
    skin.tree.set_focus(Some(ev));
    skin.key(KeyCode::Arrow(NavDirection::Right));
    close_to(skin.picker.picker().exposure().ev(), 1.6, 1e-10);
    skin.draft("red", "3.25");
    skin.key(KeyCode::Enter);
    assert_eq!(skin.color().r, 3.25);
    skin.click("other");
    assert!(
        matches!(skin.forwarded.as_slice(), [UiAction::Trigger { action, .. }]
        if skin.store.action_interner().resolve(*action) == Some("ink.other"))
    );
}

#[test]
fn published_exposure_commit_applies_once_for_its_live_editor() {
    for retire in [false, true] {
        let mut skin = Skin::new();
        let editor = skin.node("amp");
        let occupant = skin.tree.occupant_id(editor).unwrap();
        skin.draft("amp", "3");
        let response = skin.tree.dispatch(
            skin.mount.root(),
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                repeat: false,
            },
            Default::default(),
        );
        assert!(response.consumed);
        skin.picker.capture_text_commits(&skin.tree, &skin.store);
        let batch = skin
            .store
            .publish_frame(&mut skin.tree, [&mut skin.mount])
            .unwrap();
        assert!(batch.actions().is_empty());
        let [receipt] = batch.settlements() else {
            panic!("expected an applied local exposure commit");
        };
        assert!(matches!(
            receipt.outcome(),
            SettlementOutcome::Applied { .. }
        ));
        assert_eq!(receipt.occupant(), occupant);
        assert_eq!(skin.color(), HDR);
        if retire {
            assert!(skin.tree.retire_occupant(editor).is_some());
            assert!(!occupant.is_live_in(&skin.tree));
        }
        assert_eq!(
            skin.picker
                .settle_text_commits(&mut skin.tree, &mut skin.store, &skin.mount)
                .unwrap(),
            !retire
        );
        if retire {
            assert_eq!(skin.color(), HDR);
            assert!(skin.events().is_empty());
        } else {
            let after = Color::from_linear(8.0, 2.0, 1.0, 0.4);
            assert_eq!(skin.color(), after);
            assert!(matches!(
                skin.events().as_slice(),
                [ColorPickerEvent::Edit(edit)] if edit.tx() == receipt.tx() && edit.phase() == EditPhase::Commit && edit.before() == HDR && edit.after() == after
            ));
        }
        assert!(
            !skin
                .picker
                .settle_text_commits(&mut skin.tree, &mut skin.store, &skin.mount)
                .unwrap()
        );
        assert!(skin.events().is_empty());
    }
}

#[test]
fn stamped_exposure_commit_retries_after_phase_a_rejection() {
    let program = parse_blueprint(
        r#"@fret(1)
        extern readonly phase_a_rows: List<Int>
        export component Rows() {
            for item in phase_a_rows key item {
                text(f"{item}")
            }
        }"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    for retire_origin in [false, true] {
        let mut skin = Skin::new();
        let rows_path = skin.store.path("phase_a_rows");
        let empty = UiValue::List([].into());
        assert!(skin.store.set(rows_path, empty.clone()));
        let ingress = skin.store.enable_ingress();
        let mut rows = program
            .mount(
                &mut skin.tree,
                &mut skin.store,
                "Rows",
                MountOptions::default(),
            )
            .unwrap();
        let editor = skin.node("amp");
        let occupant = skin.tree.occupant_id(editor).unwrap();
        let origin = skin.tree.occupant_id(skin.node("sheet")).unwrap();
        let path = skin.mount.write_binding(editor, "value").unwrap().path();
        let previous = skin.store.public_value(path).unwrap().clone();
        let tx = TransactionId::allocate();
        for (phase, value) in [
            (EditPhase::Begin, previous.clone()),
            (EditPhase::Commit, "3".into()),
        ] {
            let proposal = CoreEditProposal::absolute(
                tx,
                phase,
                value,
                ChangeReason::Typing,
                SeatId::PRIMARY,
                skin.tree.surface_origin(skin.mount.root()),
            )
            .with_occupant(origin)
            .with_writer(WriterAuthority::MountedLocalPath(path))
            .with_address_revision(skin.store.revision(path));
            assert!(skin.tree.queue_path_proposal(
                occupant,
                path,
                None,
                ChangeSource::Keyboard,
                proposal,
                phase == EditPhase::Commit
            ));
        }
        let stamps = skin.tree.queued_authored_input().1.to_vec();
        skin.picker.capture_text_commits(&skin.tree, &skin.store);
        let pending_rows = UiValue::List([UiValue::I64(7)].into());
        ingress.submit(rows_path, pending_rows.clone());
        let error = skin
            .store
            .publish_frame(&mut skin.tree, [&mut skin.mount])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("must participate in publication")
        );
        assert_eq!(skin.tree.queued_authored_input().1, stamps);
        assert_eq!(skin.store.public_value(path), Some(&previous));
        assert_eq!(skin.store.public_value(rows_path), Some(&empty));
        assert!(!ingress.is_empty());
        assert!(skin.store.edit_settlement_for(occupant, tx).is_none());
        assert!(
            !skin
                .picker
                .settle_text_commits(&mut skin.tree, &mut skin.store, &skin.mount)
                .unwrap()
        );
        assert_eq!(skin.color(), HDR);
        assert!(skin.events().is_empty());

        let batch = skin
            .store
            .publish_frame(&mut skin.tree, [&mut skin.mount, &mut rows])
            .unwrap();
        assert!(ingress.is_empty());
        assert_eq!(skin.store.public_value(rows_path), Some(&pending_rows));
        assert!(batch.actions().is_empty());
        assert!(
            matches!(batch.settlements(), [receipt] if receipt.tx() == tx && receipt.occupant() == occupant && matches!(receipt.outcome(), SettlementOutcome::Applied { .. }))
        );
        if retire_origin {
            assert!(skin.tree.retire_occupant(origin.node()).is_some());
            assert!(occupant.is_live_in(&skin.tree));
        }
        assert_eq!(
            skin.picker
                .settle_text_commits(&mut skin.tree, &mut skin.store, &skin.mount)
                .unwrap(),
            !retire_origin
        );
        if retire_origin {
            assert_eq!(skin.color(), HDR);
            assert!(skin.events().is_empty());
        } else {
            assert_eq!(skin.color(), Color::from_linear(8.0, 2.0, 1.0, 0.4));
            assert!(
                matches!(skin.events().as_slice(), [ColorPickerEvent::Edit(edit)] if edit.tx() == tx)
            );
        }
        assert!(
            !skin
                .picker
                .settle_text_commits(&mut skin.tree, &mut skin.store, &skin.mount)
                .unwrap()
        );
        assert!(skin.events().is_empty());
    }
}

#[test]
fn read_only_saved_and_recent_swatches_cannot_commit_a_color() {
    let mut skin = Skin::new();
    skin.click("keep");
    let request = skin.eyedropper();
    assert!(
        skin.picker
            .resolve_eyedropper(&skin.tree, &mut skin.store, request, Some(Color::BLACK))
            .unwrap()
    );
    let sampled = skin.color();
    assert!(
        skin.picker
            .accept_edit(&mut skin.tree, &mut skin.store, request.id, sampled)
            .unwrap()
    );
    skin.events();
    let baseline = Color::from_linear(0.2, 0.3, 0.4, 0.75);
    skin.picker
        .replace_color(&mut skin.tree, &mut skin.store, baseline)
        .unwrap();
    skin.flush();
    let root = skin.picker.parts().root();
    skin.tree
        .set_pseudo_state(root, PseudoState::READ_ONLY, true);
    for part in ["saved_swatch", "recent_swatch"] {
        let node = skin
            .mount
            .live_nodes()
            .find(|&node| skin.mount.part(node) == Some(part))
            .unwrap();
        skin.click_node(node);
        assert_eq!(skin.color(), baseline);
        assert!(skin.events().is_empty());
    }
}

#[test]
fn independent_skin_uses_saved_recent_colors_and_rejects_stale_sampling_replies() {
    let mut skin = Skin::new();
    skin.click("keep");
    assert_eq!(skin.picker.picker().saved_swatches(), &[HDR]);
    let saved = skin
        .mount
        .live_nodes()
        .find(|&node| skin.mount.part(node) == Some("saved_swatch"))
        .unwrap();
    let request = skin.eyedropper();
    skin.click("stop");
    assert_eq!(
        skin.events(),
        [ColorPickerEvent::EyedropperCancelled(request)]
    );
    let next = skin.eyedropper();
    assert_ne!(next, request);
    assert!(
        !skin
            .picker
            .resolve_eyedropper(&skin.tree, &mut skin.store, request, Some(Color::BLACK))
            .unwrap()
    );
    let sampled = Color::from_linear(0.1, 0.2, 0.3, 1.0);
    assert!(
        skin.picker
            .resolve_eyedropper(&skin.tree, &mut skin.store, next, Some(sampled))
            .unwrap()
    );
    assert!(
        !skin
            .picker
            .resolve_eyedropper(&skin.tree, &mut skin.store, next, None)
            .unwrap()
    );
    let chosen = Color {
        a: HDR.a,
        ..sampled
    };
    assert_eq!(skin.color(), chosen);
    assert!(skin.picker.picker().recent_swatches().is_empty());
    assert!(
        skin.picker
            .accept_edit(&mut skin.tree, &mut skin.store, next.id, chosen)
            .unwrap()
    );
    skin.flush();
    let recent = skin
        .mount
        .live_nodes()
        .find(|&node| skin.mount.part(node) == Some("recent_swatch"))
        .unwrap();
    skin.click_node(saved);
    assert_eq!(skin.color(), HDR);
    let events = skin.events();
    let [ColorPickerEvent::Edit(_), ColorPickerEvent::Edit(edit)] = events.as_slice() else {
        panic!("expected both swatch edits");
    };
    assert!(
        skin.picker
            .accept_edit(&mut skin.tree, &mut skin.store, edit.tx(), HDR)
            .unwrap()
    );
    skin.flush();
    skin.click_node(recent);
    assert_eq!(skin.color(), chosen);
    let events = skin.events();
    let [ColorPickerEvent::Edit(edit)] = events.as_slice() else {
        panic!("expected one swatch edit");
    };
    assert!(
        skin.picker
            .accept_edit(&mut skin.tree, &mut skin.store, edit.tx(), chosen)
            .unwrap()
    );
    assert_eq!(skin.picker.picker().saved_swatches(), &[HDR]);
    assert_eq!(skin.picker.picker().recent_swatches(), &[chosen, HDR]);

    let before_close = skin.eyedropper();
    skin.click("dismiss");
    assert_eq!(
        skin.events(),
        [
            ColorPickerEvent::EyedropperCancelled(before_close),
            ColorPickerEvent::Closed
        ]
    );
    skin.picker.open(&mut skin.tree, &mut skin.store).unwrap();
    assert!(
        !skin
            .picker
            .resolve_eyedropper(
                &skin.tree,
                &mut skin.store,
                before_close,
                Some(Color::WHITE)
            )
            .unwrap()
    );
    assert_eq!(skin.color(), chosen);
}

#[test]
fn malformed_replacement_skin_preserves_the_attached_picker() {
    let mut skin = Skin::new();
    let plane = skin.node("sheet");
    let materials = skin.material_floats();
    assert_eq!(materials.len(), 2);
    for candidate in [
        SKIN.replace("as part plane {", "{"),
        SKIN.replace("as part hue_track", "as part plane"),
    ] {
        assert_ne!(candidate, SKIN);
        assert!(
            patch_blueprint(
                &mut skin.tree,
                &mut skin.store,
                &mut skin.mount,
                parse_blueprint_with_tags(&candidate, TAGS).unwrap()
            )
            .is_err()
        );
        assert_eq!(skin.node("sheet"), plane);
        assert_eq!(skin.color(), HDR);
        assert_eq!(skin.material_floats(), materials);
    }
    let revised = SKIN.replace("SDR preview", "SDR preview only");
    patch_blueprint(
        &mut skin.tree,
        &mut skin.store,
        &mut skin.mount,
        parse_blueprint_with_tags(&revised, TAGS).unwrap(),
    )
    .unwrap();
    skin.flush();
    assert_eq!(skin.node("sheet"), plane);
    assert_eq!(skin.material_floats(), materials);
    skin.click("perceptual");
    assert_eq!(skin.picker.picker().plane(), ColorPlane::Okhsl);
}

#[test]
fn color_drag_is_owned_by_the_physical_device_even_when_pointer_ids_match() {
    use fret_core::{InputDeviceId, input::PointerDispatchOptions};
    let mut skin = Skin::new();
    let track = skin.node("sheet");
    let start = skin.point(track, 0.5, 0.5);
    let end = skin.point(track, 0.9, 0.9);
    let surface = skin.mount.root();
    let a = InputDeviceId(41);
    let b = InputDeviceId(42);
    let send = |skin: &mut Skin, device, event: InputEvent| {
        let mut response = skin.tree.dispatch_with_pointer_options(
            surface,
            event.clone(),
            Default::default(),
            PointerDispatchOptions::default().with(|options| {
                options.device = Some(device);
                options.collect_gestures = None;
            }),
        );
        skin.picker
            .handle_input(
                &mut skin.tree,
                &mut skin.store,
                surface,
                &event,
                &mut response,
            )
            .unwrap();
    };
    send(
        &mut skin,
        a,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
    );
    assert_eq!(
        skin.tree
            .pointer_capture_for_device(a, PointerId::Mouse)
            .unwrap()
            .target(),
        track
    );
    let preview = skin.color();
    let _ = skin.events();
    send(
        &mut skin,
        b,
        PointerPhase::Move([1.0, 1.0]).at(PointerId::Mouse, end),
    );
    send(
        &mut skin,
        b,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end),
    );
    assert_eq!(skin.color(), preview);
    assert!(skin.events().is_empty());
    send(
        &mut skin,
        a,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end),
    );
    assert!(matches!(
        skin.events().as_slice(),
        [ColorPickerEvent::Edit(edit)] if edit.phase() == EditPhase::Commit
    ));
}

#[test]
fn color_drag_only_honors_explicit_cancellation_from_its_seat() {
    use fret_core::{InputDeviceId, PointerDispatchOptions};

    const SEAT: SeatId = SeatId(2);
    const DEVICE: InputDeviceId = InputDeviceId(41);
    let mut skin = Skin::new();
    let surface = skin.mount.root();
    let track = skin.node("sheet");
    let point = skin.point(track, 0.6, 0.7);
    skin.tree.set_pointer_device_seat(DEVICE, SEAT);
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    let mut response = skin.tree.dispatch_with_pointer_options(
        surface,
        down.clone(),
        Default::default(),
        PointerDispatchOptions::default().with(|options| {
            options.device = Some(DEVICE);
            options.collect_gestures = None;
        }),
    );
    assert_eq!(response.seat, SEAT);
    skin.picker
        .handle_input(
            &mut skin.tree,
            &mut skin.store,
            surface,
            &down,
            &mut response,
        )
        .unwrap();
    let preview = skin.color();
    assert_ne!(preview, HDR);
    let events = skin.events();
    let [ColorPickerEvent::Edit(begin), ColorPickerEvent::Edit(live)] = events.as_slice() else {
        panic!("expected an active color drag");
    };
    assert_eq!(
        [begin.phase(), live.phase()],
        [EditPhase::Begin, EditPhase::Live]
    );

    for event in [
        InputEvent::Cancel {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        },
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
            repeat: false,
        },
    ] {
        skin.send(event);
        assert_eq!(skin.color(), preview);
        assert!(skin.events().is_empty());
        assert_eq!(
            skin.tree
                .pointer_capture_for_device(DEVICE, PointerId::Mouse)
                .unwrap()
                .target(),
            track
        );
    }

    assert!(
        skin.send(InputEvent::Cancel {
            seat: SEAT,
            device: ActiveInputDevice::Gamepad,
        })
        .consumed
    );
    let events = skin.events();
    let [ColorPickerEvent::Edit(cancel)] = events.as_slice() else {
        panic!("expected the drag to cancel once");
    };
    assert_eq!(
        (cancel.tx(), cancel.phase(), cancel.after()),
        (begin.tx(), EditPhase::Cancel, HDR)
    );
    assert_eq!(skin.color(), HDR);
    assert!(
        skin.tree
            .pointer_capture_for_device(DEVICE, PointerId::Mouse)
            .is_none()
    );
}

#[test]
fn color_drag_cancels_on_reconcile_when_open_picker_becomes_uneditable() {
    for prop in ["readonly", "disabled"] {
        let source = SKIN
            .replace(
                "export component InkPanel",
                "extern readonly blocked: Bool\nexport component InkPanel",
            )
            .replace(
                "bg: $ink.face,",
                &format!("bg: $ink.face,\n        {prop}: blocked,"),
            );
        let mut skin = Skin::with_source(&source);
        let track = skin.node("sheet");
        let start = skin.point(track, 0.5, 0.5);
        assert!(
            skin.pointer(PointerPhase::Down(PointerButton::Primary), start)
                .consumed
        );
        assert_ne!(skin.color(), HDR);
        let _ = skin.events();
        let path = skin.store.path("blocked");
        assert!(skin.store.set(path, true.into()));
        skin.flush();
        assert_eq!(skin.color(), HDR, "{prop}");
        assert!(skin.tree.pointer_capture(PointerId::Mouse).is_none());
        assert!(matches!(
            skin.events().as_slice(),
            [ColorPickerEvent::Edit(edit)] if edit.phase() == EditPhase::Cancel
        ));
    }
}

#[test]
fn eyedropper_cancels_once_when_its_seat_mount_or_editability_retires() {
    const SEAT: SeatId = SeatId(7);
    for revoked in ["disabled", "read-only", "plane", "seat", "mount"] {
        for reconcile_first in [false, true] {
            let mut skin = Skin::new();
            let surface = skin.mount.root();
            let button = skin.node("sample");
            assert!(skin.tree.set_focus_for_seat(surface, SEAT, button));
            skin.send(InputEvent::Confirm {
                device: ActiveInputDevice::Gamepad,
                seat: SEAT,
            });
            let events = skin.events();
            let [ColorPickerEvent::EyedropperRequested(request)] = events.as_slice() else {
                panic!("expected an eyedropper request from the secondary seat");
            };
            assert_eq!(skin.value("sampling").as_bool(), Some(true));

            match revoked {
                "seat" => skin.tree.retire_input_seat(SEAT),
                "mount" => assert!(skin.tree.retire_occupant(surface).is_some()),
                _ => {
                    let (node, prop) = match revoked {
                        "plane" => (skin.node("sheet"), "read-only"),
                        prop => (skin.picker.parts().root(), prop),
                    };
                    assert!(
                        skin.tree
                            .node_mut(node)
                            .unwrap()
                            .apply_property(prop, &true.into())
                    );
                }
            }
            if reconcile_first {
                skin.picker
                    .reconcile(
                        &mut skin.tree,
                        &mut skin.store,
                        &skin.mount,
                        &Default::default(),
                    )
                    .unwrap();
                assert_eq!(skin.value("sampling").as_bool(), Some(false), "{revoked}");
                assert_eq!(
                    skin.events(),
                    [ColorPickerEvent::EyedropperCancelled(*request)],
                    "{revoked}"
                );
            }
            assert!(
                !skin
                    .picker
                    .resolve_eyedropper(&skin.tree, &mut skin.store, *request, Some(Color::WHITE))
                    .unwrap(),
                "{revoked}"
            );
            if reconcile_first {
                assert!(skin.events().is_empty(), "{revoked}");
            } else {
                assert_eq!(
                    skin.events(),
                    [ColorPickerEvent::EyedropperCancelled(*request)],
                    "{revoked}"
                );
            }
            assert_eq!(skin.color(), HDR, "{revoked}");
            assert_eq!(skin.value("sampling").as_bool(), Some(false), "{revoked}");
            skin.picker
                .reconcile(
                    &mut skin.tree,
                    &mut skin.store,
                    &skin.mount,
                    &Default::default(),
                )
                .unwrap();
            assert!(skin.events().is_empty(), "{revoked}");
        }
    }
}

#[test]
fn routine_refresh_preserves_picker_gesture_and_updates_after_cancel() {
    let mut skin = Skin::new();
    let point = skin.point(skin.node("sheet"), 0.75, 0.5);
    skin.pointer(PointerPhase::Down(PointerButton::Primary), point);
    let draft = skin.color();
    let external = Color::from_linear(0.1, 0.2, 0.3, 0.5);
    assert_ne!(draft, external);
    assert!(
        !skin
            .picker
            .sync_confirmed_color(&mut skin.tree, &mut skin.store, external)
            .unwrap()
    );
    assert_eq!(skin.color(), draft);
    skin.key(KeyCode::Escape);
    assert!(
        skin.picker
            .sync_confirmed_color(&mut skin.tree, &mut skin.store, external)
            .unwrap()
    );
    assert_eq!(skin.color(), external);
    assert_eq!(
        skin.value("hex").as_str(),
        Some(skin.picker.picker().hex_preview().as_str())
    );
}

#[test]
fn okhsl_denormal_and_zero_rgb_stay_finite() {
    let subnormal = f32::from_bits(1);
    let samples = [
        Color::from_linear(0.0, 0.0, 0.0, 1.0),
        Color::from_linear(subnormal, 0.0, 0.0, 1.0),
        Color::from_linear(0.0, subnormal, 0.0, 1.0),
        Color::from_linear(0.0, 0.0, subnormal, 1.0),
        Color::from_linear(f32::MIN_POSITIVE, 0.0, 0.0, 1.0),
        Color::from_linear(1e-20, 1e-20, 0.0, 1.0),
        Color::from_linear(1e-30, 2e-30, 3e-30, 1.0),
        Color::from_linear(1.0, 1.0, 1.0, 1.0),
    ];
    for color in samples {
        let mut picker = ColorPicker::new(color).unwrap();
        picker.set_plane(ColorPlane::Okhsl);
        let [h, s, l] = picker.coordinates();
        assert!(
            h.is_finite() && (0.0..=360.0).contains(&h),
            "{color:?} -> h={h}"
        );
        assert!(
            s.is_finite() && (0.0..=1.0).contains(&s),
            "{color:?} -> s={s}"
        );
        assert!(
            l.is_finite() && (0.0..=1.0).contains(&l),
            "{color:?} -> l={l}"
        );
        picker.set_coordinates([h, s, l]).unwrap();
        assert!(
            picker.linear().to_array().into_iter().all(f32::is_finite),
            "{color:?} roundtrip produced non-finite linear RGB"
        );
    }
}

#[test]
fn color_value_error_covers_every_variant() {
    use fret_inspector::color::ColorValueError;
    assert_eq!(
        ColorPicker::new(Color::from_linear(-0.1, 0.0, 0.0, 1.0)).unwrap_err(),
        ColorValueError::InvalidColor
    );
    assert_eq!(
        ColorPicker::new(Color::from_linear(f32::NAN, 0.0, 0.0, 1.0)).unwrap_err(),
        ColorValueError::InvalidColor
    );
    assert_eq!(
        ColorPicker::new(Color::from_linear(0.5, 0.5, 0.5, 1.5)).unwrap_err(),
        ColorValueError::InvalidColor
    );

    let mut picker = ColorPicker::new(Color::from_linear(0.5, 0.25, 0.1, 1.0)).unwrap();
    assert_eq!(
        picker.set_number(ColorNumber::Hue, f64::NAN),
        Err(ColorValueError::InvalidNumber)
    );
    assert_eq!(
        picker.set_coordinates([f64::INFINITY, 0.5, 0.5]),
        Err(ColorValueError::InvalidNumber)
    );
    assert_eq!(
        picker.commit_hex("not-a-hex"),
        Err(ColorValueError::InvalidHex)
    );
    assert_eq!(
        picker.set_number(ColorNumber::Exposure, 10_000.0),
        Err(ColorValueError::InvalidExposure)
    );
}

#[test]
fn eyedropper_works_without_optional_close_part() {
    let source = SKIN.replace(" as part close", "");
    let Skin {
        mut tree,
        mut store,
        mut mount,
        picker,
        ..
    } = Skin::with_source(&source);
    let panel = picker.parts().root();
    picker.detach(&mut tree);
    tree.node_mut(panel)
        .unwrap()
        .edit_style(|style| {
            style.width = Length::Px(400.0);
            style.height = Length::Px(340.0);
        })
        .unwrap();
    let surface = mount.root();
    let mut layer = Layer::new(panel, LayerKind::Popover);
    layer.dismiss_on_backdrop = false;
    tree.open_presentation(OpenPresentation::surface(surface, layer))
        .unwrap();
    let open = store.path("open");
    let path = store.path("tint");
    assert!(store.set(open, true.into()));
    assert!(store.set(path, HDR.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let popover = ColorPickerPopover::new(surface, panel, panel, open);
    let mut session = ColorPickerSession::default();
    session
        .open_value(&mut tree, &mut store, &mount, popover, path, HDR)
        .unwrap();
    assert!(session.part(&tree, &mount, "close").is_none());

    let button = mount.named_node("sample").unwrap();
    assert!(tree.trigger_for_seat(
        button,
        &EventKind::Click,
        ChangeSource::Mouse,
        SeatId::PRIMARY
    ));
    let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert!(
        session
            .handle_action(
                &mut tree,
                &mut store,
                &mount,
                &batch.actions()[0],
                "ink.channel"
            )
            .unwrap()
    );
    assert!(session.controller().unwrap().eyedropper_request().is_some());

    let device = InputDeviceId::DEFAULT;
    let point = [700.0, 500.0];
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    let up = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point);
    assert!(
        !session
            .pre_dispatch(&mut tree, &mut store, &mount, surface, device, &down)
            .unwrap()
    );
    assert_eq!(session.sampling_contact(), Some((device, PointerId::Mouse)));
    let mut response = tree.dispatch_with_pointer_options(
        surface,
        down,
        Default::default(),
        PointerDispatchOptions::default().with(|options| options.device = Some(device)),
    );
    session
        .handle_input(
            &mut tree,
            &mut store,
            surface,
            &PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point),
            &mut response,
            |_, _, _| unreachable!(),
        )
        .unwrap();
    let sampled = Color::from_linear(0.125, 0.5, 0.75, 1.0);
    assert!(
        !session
            .pre_dispatch(&mut tree, &mut store, &mount, surface, device, &up)
            .unwrap()
    );
    let mut up_response = tree.dispatch_with_pointer_options(
        surface,
        up.clone(),
        Default::default(),
        PointerDispatchOptions::default().with(|options| options.device = Some(device)),
    );
    session
        .handle_input(
            &mut tree,
            &mut store,
            surface,
            &up,
            &mut up_response,
            |_, _, _| Some(sampled),
        )
        .unwrap();
    assert!(up_response.consumed);
    session.apply_value_edits(&mut tree, &mut store).unwrap();
    assert_eq!(
        store.public_value(path).and_then(UiValue::as_color),
        Some(Color::from_linear(0.125, 0.5, 0.75, HDR.a))
    );
}
