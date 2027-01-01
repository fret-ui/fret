use std::borrow::Cow;

use fret_a11y::accesskit;
use fret_core::{
    ChangeSource, EditPhase, InputEvent, KeyCode, KeyStroke, PointerButton, PointerId, SeatId,
    UiValue, input::PointerPhase, semantics::SemanticsRole,
};
use fret_data::{DataStore, FieldKind, UiReflect, UiSchema, fret_schema};
use fret_inspector::HistorySink;
use fret_inspector::{
    DocumentId, InspectorController, InspectorTargets, ModelInspectorParts, ReflectedSink,
    TargetId, TargetRef,
    color::{ColorEditKind, ColorPicker, ColorPickerController, ColorPickerEvent},
};
use fret_render::Color;
use fret_test::{Finder, FretTester};

use super::{
    A11y, click, key, labelled, mount, mount_studio_inspector, point, pump, store, triggers,
};
use crate::skins::common::{control_for_part, node, unique};

const COLOR_PICKER_IMPORTS: &str = r#"
import "@fret_ui/studio" as studio
import "@fret_ui/studio" as workbench
import { ColorPickerSwatches, ColorPickerView } from "@fret_ui/studio"
import { studio_dark } from "@fret_ui/studio/themes"

state picker_view: ColorPickerView = {}
state swatches: ColorPickerSwatches = {}
action save_color_swatch() = "color.save_swatch"
action choose_color_swatch(Color) = "color.choose_swatch"
action sample_color() = "color.sample"
action cancel_color_sample() = "color.cancel_sample"
action change_color_readout() = "color.readout"
"#;

#[test]
fn color_picker_skins_keep_hdr_swatches_and_reject_stale_samples() {
    let minimal = r#"@fret(1)

import { ColorPickerView } from "@fret_ui/studio"

import "@fret_ui/studio/themes"

struct Swatch {
    id: String
    color: Color
    label: String
}

struct Swatches {
    saved: List<Swatch> = []
    recent: List<Swatch> = []
}

action cancel() = "cancel"

action sample() = "sample"

action save() = "save"

action saved(Color) = "saved"

export component MinimalPicker() {
    state picker_view: ColorPickerView = {}
    state picker_swatches: Swatches = {}
    hdr_color_picker &color_picker_panel(
        key: "color-picker-panel",
        picker_view <=> picker_view,
        picker_swatches <=> picker_swatches,
    ) {
        col(w: 96px) {
            frame(w: 1fr, h: 24px) as part plane
            frame(w: 1fr, h: 12px) as part hue_track
            frame(w: 1fr, h: 12px) as part alpha_track
            button &save_swatch(a11y_label: "Save swatch", w: 1fr, h: 24px) as part save_swatch {
                on click => emit save()
            }
            button &eyedropper(a11y_label: "Eyedropper", w: 1fr, h: 24px) as part eyedropper {
                on click => emit sample()
            }
            if picker_view.sampling {
                button &cancel_eyedropper(a11y_label: "Cancel eyedropper", w: 1fr, h: 24px) as part cancel_eyedropper {
                    on click => emit cancel()
                }
            }
            for swatch in picker_swatches.saved key swatch.id {
                button &saved_swatch(w: 32px, h: 24px, a11y_label: swatch.label) as part saved_swatch {
                    on click => emit saved(swatch.color)
                }
            }
        }
    }
}
"#;
    for (imports, body, root_key, trigger_key) in [
        (
            COLOR_PICKER_IMPORTS,
            r#"studio::ColorPickerPopover(open <=> open, picker_view <=> picker_view,
    swatches <=> swatches, hex <=> hex, sample_scope: "Sample this window") {
    on save_swatch => emit save_color_swatch()
    on saved_swatch(color) => emit choose_color_swatch(color)
    on eyedropper => emit sample_color()
    on cancel_eyedropper => emit cancel_color_sample()
}"#,
            "color-picker-controls",
            Some("Color"),
        ),
        (
            COLOR_PICKER_IMPORTS,
            r#"workbench::WorkbenchColorPicker(
    color: #ccc,
    label: "Tint",
    open <=> open,
    picker_view <=> picker_view,
    swatches <=> swatches,
    hex <=> hex,
    sample_scope: "Sample this window",
) {
    on save_swatch => emit save_color_swatch()
    on choose(color) => emit choose_color_swatch(color)
    on eyedropper => emit sample_color()
    on cancel_eyedropper => emit cancel_color_sample()
}"#,
            "color-picker-controls",
            None,
        ),
        (minimal, r#"MinimalPicker()"#, "color-picker-panel", None),
    ] {
        let mut ui = mount(imports, body, DataStore::new(), (540.0, 620.0));
        let root = node(&ui, root_key);
        let hdr = Color {
            r: 4.0,
            g: 0.5,
            b: 0.25,
            a: 0.4,
        };
        let mut picker = ui
            .with_mount(|tree, store, _, mount| {
                let mut picker = ColorPickerController::attach(
                    tree,
                    store,
                    mount,
                    root,
                    ColorPicker::new(hdr).unwrap(),
                )
                .unwrap_or_else(|error| panic!("{body}: {error:?}"));
                picker.open(tree, store).unwrap();
                if body.contains("WorkbenchColorPicker") {
                    let open = mount.state_path(None, "open").unwrap();
                    assert!(store.set(open, true.into()));
                }
                picker
            })
            .unwrap();
        if let Some(trigger_label) = trigger_key {
            let trigger = labelled(&ui, trigger_label);
            click(&mut ui, trigger);
        }
        pump(&mut ui);
        let _ = ui.take_output();
        if imports == COLOR_PICKER_IMPORTS {
            let axes = ["plane_saturation", "plane_tone"].map(|part| {
                let mount = ui.mounted().unwrap();
                mount
                    .live_nodes()
                    .find(|&node| mount.part(node) == Some(part) && ui.tree.is_available(node))
                    .unwrap_or_else(|| panic!("missing {part} in {body}"))
            });
            let surface = ui.root();
            let mut a11y = A11y::new(&ui);
            for ((axis, label), value) in axes
                .into_iter()
                .zip(["Saturation", "Value"])
                .zip([0.4, 0.6])
            {
                let published = a11y.node(axis);
                assert_eq!(published.role(), accesskit::Role::SpinButton);
                assert_eq!(published.label().as_deref(), Some(label));
                assert!(published.data().numeric_value().is_some());
                let (target_node, target_tree) = published.locate();
                let request = accesskit::ActionRequest {
                    action: accesskit::Action::SetValue,
                    target_tree,
                    target_node,
                    data: Some(accesskit::ActionData::NumericValue(value)),
                };
                let fret_a11y::ActionResult::Widget(request) =
                    a11y.bridge.action(&mut ui.tree, request)
                else {
                    panic!("{body}: {label} did not accept a numeric action");
                };
                let before = picker.picker().linear();
                assert!(
                    picker
                        .dispatch_semantic(&mut ui.tree, &mut ui.store, surface, request)
                        .unwrap()
                );
                let events: Vec<_> = picker.drain_events().collect();
                assert!(matches!(events.as_slice(), [ColorPickerEvent::Edit(edit)]
                    if edit.phase() == EditPhase::Commit && edit.before() == before && edit.after() == picker.picker().linear()));
                pump(&mut ui);
                a11y.update(&ui);
                let numeric = a11y.node(axis).data().numeric_value().unwrap();
                assert!((numeric - value).abs() < 1e-6);
            }
            picker
                .replace_color(&mut ui.tree, &mut ui.store, hdr)
                .unwrap();
            pump(&mut ui);
        }
        let press = |ui: &mut FretTester, picker: &mut ColorPickerController, target| {
            let button = ui
                .mounted()
                .unwrap()
                .live_nodes()
                .find(|&node| {
                    ui.mounted().unwrap().part(node) == Some(target) && ui.tree.is_available(node)
                })
                .unwrap_or_else(|| panic!("missing {target} in {body}"));
            let bounds = ui.tree.visual_bounds(button).unwrap();
            let hit = ui.tree.hit_test(ui.root(), point(ui, button));
            assert_eq!(hit, Some(button), "{body}: {target} at {bounds:?}");
            click(ui, button);
            let actions = ui.take_output().into_actions();
            assert!(
                actions.iter().any(|action| ui
                    .with_mount(|tree, store, _, mount| {
                        picker.handle_action(tree, store, mount, action).unwrap()
                    })
                    .unwrap()),
                "{body}: no picker action for {target}: {actions:?}"
            );
            pump(ui);
        };
        press(&mut ui, &mut picker, "save_swatch");
        assert_eq!(picker.picker().saved_swatches(), &[hdr]);
        let replacement = Color {
            r: 0.2,
            g: 0.3,
            b: 0.4,
            a: 0.8,
        };
        picker
            .replace_color(&mut ui.tree, &mut ui.store, replacement)
            .unwrap();
        press(&mut ui, &mut picker, "saved_swatch");
        assert_eq!(picker.picker().linear(), hdr);
        assert!(picker.drain_events().any(|event| matches!(event,
            ColorPickerEvent::Edit(edit) if edit.kind() == ColorEditKind::OneShot && edit.after() == hdr
        )));
        press(&mut ui, &mut picker, "eyedropper");
        let request = picker
            .drain_events()
            .find_map(|event| match event {
                ColorPickerEvent::EyedropperRequested(request) => Some(request),
                _ => None,
            })
            .unwrap();
        press(&mut ui, &mut picker, "cancel_eyedropper");
        assert!(
            !picker
                .resolve_eyedropper(&ui.tree, &mut ui.store, request, Some(replacement))
                .unwrap()
        );
        press(&mut ui, &mut picker, "eyedropper");
        let current = picker
            .drain_events()
            .find_map(|event| match event {
                ColorPickerEvent::EyedropperRequested(request) => Some(request),
                _ => None,
            })
            .unwrap();
        assert!(
            picker
                .resolve_eyedropper(&ui.tree, &mut ui.store, current, Some(replacement))
                .unwrap()
        );
        assert_eq!(
            picker.picker().linear(),
            Color {
                a: hdr.a,
                ..replacement
            }
        );
    }
}

#[test]
fn short_color_popover_scrolls_to_the_final_saved_swatch() {
    let mut ui = mount(
        COLOR_PICKER_IMPORTS,
        r#"studio::ColorPickerPopover(open <=> open, picker_view <=> picker_view,
    swatches <=> swatches, hex <=> hex, label: "Edit color") {
    on saved_swatch(color) => emit choose_color_swatch(color)
}"#,
        DataStore::new(),
        (360.0, 235.0),
    );
    let root = node(&ui, "color-picker-controls");
    let colors: Vec<_> = (0..24)
        .map(|index| Color::from_linear(index as f32 / 24.0, 0.5, 0.25, 1.0))
        .collect();
    let mut picker = ui
        .with_mount(|tree, store, _, mount| {
            let mut picker = ColorPickerController::attach(
                tree,
                store,
                mount,
                root,
                ColorPicker::new(Color::WHITE).unwrap(),
            )
            .unwrap();
            picker.open(tree, store).unwrap();
            picker
                .set_saved_swatches(tree, store, colors.iter().copied())
                .unwrap();
            picker
        })
        .unwrap();
    let trigger = labelled(&ui, "Edit color");
    click(&mut ui, trigger);
    pump(&mut ui);
    let panel = node(&ui, "color-picker-panel");
    let final_color = *colors.last().unwrap();
    let swatch = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .filter(|&node| ui.mounted().unwrap().part(node) == Some("saved_swatch"))
        .max_by(|left, right| {
            let bounds = |node| ui.tree.bounds(node).unwrap();
            let (left, right) = (bounds(*left), bounds(*right));
            left.y.total_cmp(&right.y).then(left.x.total_cmp(&right.x))
        })
        .unwrap();
    let bounds = ui.tree.visual_bounds(panel).unwrap();
    let [center_x, center_y] = point(&ui, swatch);
    assert!(!bounds.contains(center_x, center_y));
    assert!(
        ui.tree
            .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, swatch)
    );
    pump(&mut ui);
    let [center_x, center_y] = point(&ui, swatch);
    assert!(
        ui.tree
            .visual_bounds(panel)
            .unwrap()
            .contains(center_x, center_y)
    );
    assert_ne!(ui.tree.scroll_offset(panel), [0.0; 2]);
    let _ = ui.take_output();
    click(&mut ui, swatch);
    let actions = ui.take_output().into_actions();
    assert!(actions.iter().any(|action| {
        ui.with_mount(|tree, store, _, mount| {
            picker.handle_action(tree, store, mount, action).unwrap()
        })
        .unwrap()
    }));
    assert_eq!(picker.picker().linear(), final_color);
}

const INHERITED_TINT: Color = Color::from_linear(0.02, 0.3, 0.52, 1.0);
const OVERRIDE_TINT: Color = Color::from_linear(0.75, 0.18, 0.06, 1.0);

struct Tint {
    override_color: Option<Color>,
    rim: Color,
}

impl UiReflect for Tint {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Owned(fret_schema!("Surface";
            "tint" => "Tint", FieldKind::Color;
            "rim" => "Rim", FieldKind::Rgb;
        ))
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        match path {
            "tint" => Some(self.override_color.unwrap_or(INHERITED_TINT).into()),
            "rim" => Some(self.rim.into()),
            _ => None,
        }
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        if path == "rim"
            && let Some(color) = value.as_color()
        {
            self.rim = color;
            return true;
        }
        false
    }

    fn field_override(&self, path: &str) -> Option<Option<UiValue>> {
        (path == "tint").then(|| self.override_color.map(Into::into))
    }

    fn set_field_override(&mut self, path: &str, value: Option<UiValue>) -> bool {
        if path != "tint" {
            return false;
        }
        self.override_color = value.and_then(|value| value.as_color());
        true
    }
}

struct TintTargets([Tint; 2]);

impl TintTargets {
    fn new() -> Self {
        Self([Some(OVERRIDE_TINT), None].map(|override_color| Tint {
            override_color,
            rim: OVERRIDE_TINT,
        }))
    }
}

impl InspectorTargets for TintTargets {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
        (target.document == DocumentId(1)).then_some(())?;
        Some(self.0.get(usize::try_from(target.target.0).ok()?)?)
    }

    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
        (target.document == DocumentId(1)).then_some(())?;
        Some(self.0.get_mut(usize::try_from(target.target.0).ok()?)?)
    }
}

#[test]
fn property_inspector_emits_color_updates_and_reverts_model_overrides() {
    let mut ui = mount_studio_inspector(vec![TargetId(0), TargetId(1)]);
    let mut targets = TintTargets::new();
    let mut controller = InspectorController::default();
    let inspector = ui.mounted().unwrap().named_node("inspector").unwrap();
    let mut parts = ui
        .with_mount(|tree, store, _, mount| {
            let mut parts = ModelInspectorParts::attach(tree, store, mount, inspector).unwrap();
            parts
                .publish(&mut controller, &targets, tree, store, mount)
                .unwrap();
            parts
        })
        .unwrap();
    pump(&mut ui);
    let button = |label| Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
    let swatch = unique(&ui, button("Tint"));
    let mount = ui.mounted().unwrap();
    let row = std::iter::successors(Some(swatch), |&node| ui.tree.parent(node))
        .find(|&node| mount.part(node) == Some("property"))
        .unwrap();
    for (ancestor, caption) in [(row, "Mixed"), (swatch, "Mixed colors")] {
        assert!(
            mount.live_nodes().any(|node| {
                ui.tree.is_painted(node)
                    && ui
                        .tree
                        .text_content(node)
                        .is_some_and(|text| text.as_str() == caption)
                    && std::iter::successors(ui.tree.parent(node), |&node| ui.tree.parent(node))
                        .any(|node| node == ancestor)
            }),
            "missing {caption} in {ancestor:?}"
        );
    }
    assert!(
        Finder::Role(SemanticsRole::TextInput)
            .within(Finder::Id(row))
            .find(&ui.snapshot())
            .is_empty()
    );
    let rim = unique(&ui, button("Rim"));
    assert_eq!(mount.part(rim), Some("trigger"));
    let reset_finder = || button("Revert Tint").within(Finder::Id(row));
    assert!(reset_finder().find(&ui.snapshot()).is_empty());
    let control = control_for_part(&ui, swatch);
    let panel = ui
        .base
        .state(control)
        .unwrap()
        .part(fret_base::PartId("content"))
        .unwrap();
    assert!(!ui.tree.layers().contains(panel));

    ui.click(&button("Tint"), true).unwrap();
    pump(&mut ui);
    assert_eq!(
        ui.base.state(control).unwrap().accepted_value(),
        &true.into()
    );
    assert_eq!(ui.tree.layer_surface(panel), Some(ui.root()));
    assert!(triggers(&mut ui).is_empty());
    let picker_root = ui.tree.find_by_key(panel, "color-picker-controls").unwrap();
    let model = ui
        .store
        .get(ui.store.find_path("studio_model").unwrap())
        .unwrap();
    let tint_field = model.as_object().unwrap()["groups"]
        .as_list()
        .unwrap()
        .iter()
        .flat_map(|group| group.as_object().unwrap()["fields"].as_list().unwrap())
        .map(|field| field.as_object().unwrap())
        .find(|field| field["path"].as_str() == Some("tint"))
        .unwrap();
    assert_eq!(
        ui.mounted()
            .unwrap()
            .authored_row_key(&ui.store, picker_root),
        Some(tint_field["id"].as_u64().unwrap())
    );
    let mut picker = ui
        .with_mount(|tree, store, _, mount| {
            ColorPickerController::attach(
                tree,
                store,
                mount,
                picker_root,
                ColorPicker::new(INHERITED_TINT).unwrap(),
            )
            .unwrap()
        })
        .unwrap();
    pump(&mut ui);
    let plane = ui.tree.find_by_key(picker_root, "color-picker-sv").unwrap();
    let surface = ui.root();
    let plane_point = point(&ui, plane);
    assert_eq!(ui.tree.hit_test(surface, plane_point), Some(plane));
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        let event = phase.at(PointerId::Mouse, plane_point);
        let mut response = ui.dispatch(event.clone());
        picker
            .handle_input(&mut ui.tree, &mut ui.store, surface, &event, &mut response)
            .unwrap();
    }
    let chosen = picker.picker().linear();
    assert_ne!(chosen, INHERITED_TINT);
    let commits: Vec<_> = picker
        .drain_events()
        .filter_map(|event| match event {
            ColorPickerEvent::Edit(edit) if edit.phase() == EditPhase::Commit => Some(edit),
            _ => None,
        })
        .collect();
    let [edit] = commits.as_slice() else {
        panic!("expected one committed color edit, got {commits:?}");
    };
    assert_eq!(edit.after(), chosen);
    assert!(
        ui.with_mount(|tree, _, _, mount| {
            picker.dispatch_authored_edit(tree, mount, *edit, ChangeSource::Mouse, SeatId::PRIMARY)
        })
        .unwrap()
    );

    pump(&mut ui);
    let edits = triggers(&mut ui);
    let [(name, Some(payload), SeatId::PRIMARY)] = edits.as_slice() else {
        panic!("expected one typed color edit, got {edits:?}");
    };
    assert_eq!(name, "edit_color");
    let payload = payload.as_object().unwrap();
    let path = payload["path"].as_str().unwrap();
    assert_eq!(path, "tint");
    assert_eq!(payload["value"].as_color(), Some(chosen));
    controller
        .write_field(
            path,
            None,
            payload["value"].clone(),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert!(
        targets
            .0
            .iter()
            .all(|tint| tint.override_color == Some(chosen))
    );

    picker.close(&mut ui.tree, &mut ui.store).unwrap();
    ui.click(
        &Finder::Label("Close color picker").within(Finder::Id(panel)),
        true,
    )
    .unwrap();
    ui.with_mount(|tree, store, _, mount| {
        parts
            .publish(&mut controller, &targets, tree, store, mount)
            .unwrap();
    })
    .unwrap();
    pump(&mut ui);
    assert!(!ui.tree.layers().contains(panel));
    let reset = unique(&ui, reset_finder());
    assert!(ui.tree.set_focus_in(surface, reset));
    key(&mut ui, KeyCode::Enter);
    let [(name, Some(path), SeatId::PRIMARY)] = &triggers(&mut ui)[..] else {
        panic!("expected a reset request");
    };
    assert_eq!(name, "reset_override");
    assert_eq!(path.as_str(), Some("tint"));
    controller
        .revert_override(
            path.as_str().unwrap(),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert!(targets.0.iter().all(|tint| tint.override_color.is_none()));
    ui.with_mount(|tree, store, _, mount| {
        parts.publish(&mut controller, &targets, tree, store, mount)
    })
    .unwrap()
    .unwrap();
    pump(&mut ui);
    assert!(reset_finder().find(&ui.snapshot()).is_empty());
    let tint = unique(&ui, button("Tint"));
    assert_eq!(ui.mounted().unwrap().part(tint), Some("trigger"));
}

#[test]
fn open_workbench_color_picker_locks_all_editors_when_props_change() {
    use fret_core::behaviors::Interaction;

    let mut ui = mount(
        &format!(
            "{COLOR_PICKER_IMPORTS}\n{}",
            r#"
        extern readonly locked: Bool
        extern readonly disabled: Bool
        action change_channel(channel: studio::ColorChannel, value: Number)"#
        ),
        r#"workbench::WorkbenchColorPicker(color: #6dc9e0, label: "Tint", open <=> open,
    picker_view <=> picker_view, swatches <=> swatches, hex <=> hex, read_only: locked, disabled: disabled) {
    on channel_change(channel, value) => emit change_channel(channel, value)
}"#,
        store([("locked", false.into()), ("disabled", false.into())]),
        (540.0, 620.0),
    );
    let root = node(&ui, "color-picker-controls");
    let mut picker = ui
        .with_mount(|tree, store, _, mount| {
            let mut picker = ColorPickerController::attach(
                tree,
                store,
                mount,
                root,
                ColorPicker::new(Color::from_srgb8(109, 201, 224, 255)).unwrap(),
            )
            .unwrap();
            picker.open(tree, store).unwrap();
            assert!(store.set(mount.state_path(None, "open").unwrap(), true.into()));
            picker
        })
        .unwrap();
    pump(&mut ui);
    let tracks = ["plane", "hue_track", "alpha_track", "exposure_track"].map(|part| {
        let mount = ui.mounted().unwrap();
        mount
            .live_nodes()
            .find(|&node| mount.part(node) == Some(part))
            .unwrap()
    });
    let numbers = ["Red", "Green", "Blue", "Opacity", "Exposure in stops"].map(|label| {
        unique(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::SpinButton)),
        )
    });
    let hex = labelled(&ui, "Hex color");
    let surface = ui.root();
    for part in tracks.into_iter().chain(numbers).chain([hex]) {
        assert!(ui.tree.can_interact_in(surface, part, Interaction::Edit));
    }
    let drive = |ui: &mut FretTester, picker: &mut ColorPickerController, event: InputEvent| {
        let mut response = ui.dispatch(event.clone());
        picker
            .handle_input(&mut ui.tree, &mut ui.store, surface, &event, &mut response)
            .unwrap();
    };
    let initial = picker.picker().linear();
    let plane = point(&ui, tracks[0]);
    drive(
        &mut ui,
        &mut picker,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, plane),
    );
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_some());
    for path in ["locked", "disabled"] {
        let path = ui.store.path(path);
        assert!(ui.store.set(path, true.into()));
        pump(&mut ui);
        assert!(ui.tree.layers().contains(node(&ui, "color-picker-panel")));
        drive(
            &mut ui,
            &mut picker,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, plane),
        );
        assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
        assert_eq!(picker.picker().linear(), initial);
        assert!(!picker.drain_events().any(
            |event| matches!(event, ColorPickerEvent::Edit(edit) if edit.phase() == EditPhase::Commit)
        ));
        for part in tracks.into_iter().chain(numbers).chain([hex]) {
            assert!(!ui.tree.can_interact_in(surface, part, Interaction::Edit));
        }
        for track in tracks {
            let point = point(&ui, track);
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                drive(&mut ui, &mut picker, phase.at(PointerId::Mouse, point));
            }
        }
        assert_eq!(picker.picker().linear(), initial);
        assert!(picker.drain_events().next().is_none());
        assert!(ui.tree.can_interact_in(
            surface,
            labelled(&ui, "Close color picker"),
            Interaction::Activate
        ));
        assert!(ui.store.set(path, false.into()));
        pump(&mut ui);
        for part in tracks.into_iter().chain(numbers) {
            assert!(
                ui.tree.can_interact_in(surface, part, Interaction::Edit),
                "{part:?} ({:?}) is still locked after resetting {path:?}: {:?}",
                ui.mounted().unwrap().part(part),
                ui.tree.pseudo_state(part),
            );
        }
    }
}

#[test]
fn mounted_hdr_picker_routes_per_target_channels_and_retires_stale_gestures() {
    use fret_inspector::{DocumentEdit, EditHistory};

    let originals = [
        Color::from_linear(2.0, 0.5, 0.25, 0.4),
        Color::from_linear(3.0, 0.25, 0.5, 0.6),
    ];
    let mut targets = TintTargets::new();
    for (target, color) in targets.0.iter_mut().zip(originals) {
        target.override_color = Some(color);
    }
    let mut inspector = InspectorController::default();
    inspector.set_selection(DocumentId(1), [TargetId(0), TargetId(1)]);
    inspector.refresh(&targets);
    let mut ui = mount(
        COLOR_PICKER_IMPORTS,
        r#"workbench::WorkbenchColorPicker(color: #6dc9e0, label: "Tint", open <=> open,
    picker_view <=> picker_view, swatches <=> swatches, hex <=> hex, mixed: true) {
    on readout_change(_) => emit change_color_readout()
}"#,
        DataStore::new(),
        (540.0, 620.0),
    );
    let surface = ui.root();
    let root = node(&ui, "color-picker-controls");
    let mut picker = ui
        .with_mount(|tree, store, _, mount| {
            let mut picker = ColorPickerController::attach(
                tree,
                store,
                mount,
                root,
                ColorPicker::new(originals[0]).unwrap(),
            )
            .unwrap();
            picker.open(tree, store).unwrap();
            assert!(store.set(mount.state_path(None, "open").unwrap(), true.into()));
            picker
        })
        .unwrap();
    pump(&mut ui);
    let target = inspector
        .capture_color_target("tint", &ui.tree, ui.mounted().unwrap(), root)
        .unwrap();
    let mut history = EditHistory::<DocumentEdit>::default();
    let track = |ui: &FretTester, part| {
        let mount = ui.mounted().unwrap();
        mount
            .live_nodes()
            .find(|&node| mount.part(node) == Some(part))
            .unwrap()
    };
    let drive =
        |ui: &mut FretTester, picker: &mut ColorPickerController, phase: PointerPhase, point| {
            let event = phase.at(PointerId::Mouse, point);
            let mut response = ui.dispatch(event.clone());
            picker
                .handle_input(&mut ui.tree, &mut ui.store, surface, &event, &mut response)
                .unwrap();
        };
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    let mut expected = originals;
    for (index, part) in ["exposure_track", "alpha_track"].into_iter().enumerate() {
        let rect = ui.tree.visual_bounds(track(&ui, part)).unwrap();
        let point = [rect.x + rect.width * 0.35, rect.y + rect.height * 0.5];
        for phase in [down, up] {
            drive(&mut ui, &mut picker, phase, point);
        }
        let mut commits = 0;
        for event in picker.drain_events() {
            let ColorPickerEvent::Edit(edit) = event else {
                continue;
            };
            let result = inspector
                .route_color_edit(
                    &target,
                    &ui.tree,
                    ui.mounted().unwrap(),
                    edit,
                    &mut HistorySink::new(&mut history, &mut ReflectedSink::new(&mut targets)),
                )
                .unwrap();
            assert_eq!(result.is_some(), edit.phase() == EditPhase::Commit);
            if edit.phase() == EditPhase::Commit {
                commits += 1;
                for color in &mut expected {
                    match edit.kind() {
                        ColorEditKind::Exposure {
                            stops,
                            session: true,
                        } if index == 0 => {
                            let scale = stops.exp2() as f32;
                            *color = Color::from_linear(
                                color.r * scale,
                                color.g * scale,
                                color.b * scale,
                                color.a,
                            );
                        }
                        ColorEditKind::Alpha { session: true } if index == 1 => {
                            color.a = edit.after().a
                        }
                        kind => panic!("unexpected edit on {part}: {kind:?}"),
                    }
                }
            }
        }
        assert_eq!(commits, 1);
        assert_eq!(
            targets
                .0
                .each_ref()
                .map(|target| target.override_color.unwrap()),
            expected
        );
        assert_eq!(history.undo_len(), index + 1);
        inspector.refresh(&targets);
        pump(&mut ui);
    }

    let hex_tab = track(&ui, "hex_tab");
    click(&mut ui, hex_tab);
    let mut opened_hex = false;
    for action in ui.take_output().into_actions() {
        opened_hex |= ui
            .with_mount(|tree, store, _, mount| {
                picker.handle_action(tree, store, mount, &action).unwrap()
            })
            .unwrap();
    }
    assert!(opened_hex);
    pump(&mut ui);
    let hex = track(&ui, "hex");
    assert!(ui.tree.set_focus_in(surface, hex));
    let preview = picker.picker().hex_preview();
    let before_hex = picker.picker().linear();
    for (draft, invalid) in [("#12", true), ("#12345Z", true), (preview.as_str(), false)] {
        let length = ui
            .tree
            .text_edit(hex)
            .unwrap()
            .draft()
            .encode_utf16()
            .count();
        assert!(ui.tree.set_text_selection_utf16(hex, [0, length]));
        assert!(ui.dispatch(InputEvent::TextCommit(draft.into())).consumed);
        assert_eq!(ui.tree.text_edit(hex).unwrap().draft(), draft);
        assert_eq!(picker.picker().linear(), before_hex);
        ui.dispatch_raw(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
            repeat: false,
        });
        picker.capture_text_commits(&ui.tree, &ui.store);
        pump(&mut ui);
        assert!(
            ui.with_mount(|tree, store, _, mount| picker.settle_text_commits(tree, store, mount))
                .unwrap()
                .unwrap()
        );
        pump(&mut ui);
        assert_eq!(ui.tree.focused(), Some(hex));
        let access = A11y::new(&ui);
        let field = access.node(hex);
        assert_eq!(field.data().error_message().is_some(), invalid);
        assert_eq!(picker.picker().linear(), before_hex);
        assert!(picker.drain_events().next().is_none());
    }
    assert_eq!(history.undo_len(), 2);

    let alpha = track(&ui, "alpha_track");
    let alpha_point = point(&ui, alpha);
    drive(&mut ui, &mut picker, down, alpha_point);
    assert_eq!(
        ui.tree.pointer_capture(PointerId::Mouse).unwrap().target(),
        alpha
    );
    inspector.set_selection(DocumentId(1), [TargetId(1)]);
    inspector.refresh(&targets);
    picker
        .replace_color(&mut ui.tree, &mut ui.store, expected[1])
        .unwrap();
    drive(&mut ui, &mut picker, up, alpha_point);
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert!(!inspector.color_target_is_current(&target, &ui.tree, ui.mounted().unwrap()));
    for event in picker.drain_events() {
        if let ColorPickerEvent::Edit(edit) = event {
            assert_ne!(edit.phase(), EditPhase::Commit);
            assert!(
                inspector
                    .route_color_edit(
                        &target,
                        &ui.tree,
                        ui.mounted().unwrap(),
                        edit,
                        &mut HistorySink::new(&mut history, &mut ReflectedSink::new(&mut targets)),
                    )
                    .unwrap()
                    .is_none()
            );
        }
    }
    assert_eq!(history.undo_len(), 2);
    assert_eq!(
        targets
            .0
            .each_ref()
            .map(|target| target.override_color.unwrap()),
        expected
    );
}

#[test]
fn studio_drag_keeps_markers_inside_tracks_and_editors_stable() {
    for wide in [false, true] {
        drag_picker(wide);
    }
}

fn drag_picker(wide: bool) {
    use crate::craft_harness::{capture_fixture, required_bounds};
    let mut ui = mount(
        COLOR_PICKER_IMPORTS,
        if wide {
            r#"
studio::ColorPickerPopoverRoot(open <=> open, picker_view <=> picker_view, hdr: true,
    swatches <=> swatches, hex <=> hex)
"#
        } else {
            r#"
studio::ColorPickerPopover(open <=> open, picker_view <=> picker_view, hdr: true,
    swatches <=> swatches, hex <=> hex)
"#
        },
        DataStore::new(),
        (380., if wide { 920. } else { 540. }),
    );
    let surface = ui.root();
    let root = node(&ui, "color-picker-controls");
    let mut picker = ui
        .with_mount(|tree, store, _, mount| {
            let mut color = ColorPicker::new(Color::from_srgb8(126, 48, 204, 255)).unwrap();
            color.set_oklch(wide);
            color.set_reference_background(Some(Color::from_srgb8(255, 255, 255, 255)));
            let mut picker =
                ColorPickerController::attach(tree, store, mount, root, color).unwrap();
            picker.open(tree, store).unwrap();
            picker
        })
        .unwrap();
    let trigger = labelled(&ui, "Color");
    click(&mut ui, trigger);
    pump(&mut ui);
    if !wide {
        capture_fixture(&mut ui, "studio-picker-opaque.png");
    }
    let mount = ui.mounted().unwrap();
    let editors: Vec<_> = mount
        .live_nodes()
        .filter(|&id| {
            ui.tree.text_edit(id).is_some()
                && matches!(mount.part(id), Some("input" | "hex"))
                && ui.tree.is_available(id)
        })
        .collect();
    assert!(
        editors.len() >= 7,
        "expected hex and numeric editors: {editors:?}"
    );
    let drafts = |ui: &FretTester| {
        editors
            .iter()
            .map(|&id| ui.tree.text_edit(id).unwrap().draft().to_owned())
            .collect::<Vec<_>>()
    };
    for part in ["plane", "hue_track", "alpha_track", "exposure_track"] {
        let mount = ui.mounted().unwrap();
        let track = mount
            .live_nodes()
            .find(|&id| mount.part(id) == Some(part))
            .unwrap();
        let bounds = required_bounds(&ui, track);
        let container = if wide && part == "plane" {
            ui.tree.children(track)[0]
        } else if part == "hue_track" {
            ui.tree.parent(track).unwrap()
        } else {
            track
        };
        let marker = *ui
            .tree
            .children(container)
            .iter()
            .find(|&&id| {
                ui.tree
                    .visual_bounds(id)
                    .is_some_and(|b| b.width == 12. && b.height == 12.)
            })
            .unwrap_or_else(|| panic!("missing {part} marker"));
        let point = |fraction: f32| {
            [
                bounds.x + bounds.width * fraction,
                bounds.y + bounds.height * if part == "plane" { fraction } else { 0.5 },
            ]
        };
        let before = drafts(&ui);
        let mut last = point(0.4);
        for index in 0..=21 {
            let fraction = (index as f32 - 1.) / 19.;
            let pos = point(if index == 0 { 0.4 } else { fraction.min(1.) });
            let phase = match index {
                0 => PointerPhase::Down(PointerButton::Primary),
                21 => PointerPhase::Up(PointerButton::Primary),
                _ => PointerPhase::Move([pos[0] - last[0], pos[1] - last[1]]),
            };
            last = pos;
            let event = phase.at(PointerId::Mouse, pos);
            let mut response = ui.dispatch(event.clone());
            picker
                .handle_input(&mut ui.tree, &mut ui.store, surface, &event, &mut response)
                .unwrap();
            ui.pump(std::time::Duration::from_millis(16)).unwrap();
            if index < 21 {
                assert_eq!(drafts(&ui), before, "{part}/{index}");
                assert!(ui.tree.pointer_capture(PointerId::Mouse).is_some());
            }
            if wide {
                let plane = node(&ui, "color-picker-sv");
                assert_eq!(
                    ui.tree.semantic_node(plane).unwrap().label.as_deref(),
                    Some("OKLCH"),
                    "{part}/{index}"
                );
                let report = picker.picker().wide_view().contrast().unwrap();
                let mount = ui.mounted().unwrap();
                let port = |name: &str| {
                    let path = mount
                        .write_binding(root, name)
                        .map(|b| b.path())
                        .or_else(|| mount.public_binding_path(root, name))
                        .unwrap();
                    ui.store.public_value(path).unwrap().as_object().unwrap()
                };
                let view = port("picker-view");
                let projection = port("wide-view");
                for key in ["linear", "linear_rgba", "ev"] {
                    assert_eq!(view[key], projection[key], "{part}/{index}: {key}");
                }
                assert_eq!(projection["active"].as_bool(), Some(true));
                assert_eq!(
                    projection["wcag"].as_f64(),
                    Some(report.wcag_ratio),
                    "{part}/{index}"
                );
                assert_eq!(
                    projection["apca"].as_f64(),
                    Some(report.apca_lc),
                    "{part}/{index}"
                );
                assert_eq!(
                    ui.store.evaluation_faults(),
                    Default::default(),
                    "{part}/{index}"
                );
                for metric in [
                    format!("WCAG {:.2}:1", report.wcag_ratio),
                    format!(
                        "APCA {}{:.1} Lc",
                        if report.apca_lc > 0. { "+" } else { "" },
                        report.apca_lc
                    ),
                ] {
                    assert!(
                        ui.mounted().unwrap().live_nodes().any(|n| ui
                            .tree
                            .eligibility(n)
                            .is_painted()
                            && ui
                                .tree
                                .text_content(n)
                                .is_some_and(|t| t.as_str() == metric)),
                        "{part}/{index}: {metric} got {:?}",
                        ui.mounted()
                            .unwrap()
                            .live_nodes()
                            .filter_map(|n| ui.tree.text_content(n).map(|t| t.as_str().to_owned()))
                            .filter(|s| s.starts_with("WCAG") || s.starts_with("APCA"))
                            .collect::<Vec<_>>()
                    );
                }
            }
            // The gamut warnings above the tracks can wrap during HDR preview.
            let bounds = required_bounds(&ui, track);
            let m = required_bounds(&ui, marker);
            assert!(
                m.x >= bounds.x
                    && m.y >= bounds.y
                    && m.x + m.width <= bounds.x + bounds.width
                    && m.y + m.height <= bounds.y + bounds.height,
                "{part}/{index}: {m:?} outside {bounds:?}"
            );
            if index == 1 || index == 20 {
                assert!(
                    (m.x - bounds.x - fraction * (bounds.width - m.width)).abs() <= 1.,
                    "{part}/{index}: {m:?} vs {bounds:?}"
                );
            }
        }
        assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    }
}
