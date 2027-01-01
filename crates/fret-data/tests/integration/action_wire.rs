#![cfg(feature = "source")]

use std::sync::{Arc, Mutex};

use fret_core::{
    ChangeSource, CommandDescriptor, EventKind, FocusMode, FrameDiagnosticRecord,
    FrameDiagnosticSink, FrameStage, InputEvent, KeyCode, KeyStroke, Modifiers, TreeId, UiAction,
    UiTree, layout::Length,
};
use fret_data::{
    ActionInterner, ActionWireEnvelope, ActionWireError, ActionWirePayload, DataStore, UiValue,
    parse_blueprint,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};

#[test]
fn absent_actions_round_trip_against_the_host_bus() {
    let module = fret_data::parse_blueprint(
        "@fret(1)\naction ping() = \"host.ping\"\nexport component Main() { row }",
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let descriptor = module.action_descriptor("host.ping").unwrap();
    assert_eq!(descriptor.payload_layout_hash(), 0);
    assert_eq!(descriptor.payload_byte_size(), 0);
    let json = r#"{"action":"host.ping","payload":"absent"}"#;
    let envelope = ActionWireEnvelope::from_json_with_schema(json, &module).unwrap();
    assert_eq!(envelope.payload, ActionWirePayload::NoPayload);
    let mut actions = ActionInterner::default();
    let id = actions.intern("host.ping");
    assert_eq!(
        ActionWireEnvelope::from_action_with_schema(&actions, id, None, &module).unwrap(),
        envelope
    );
    assert_eq!(envelope.to_json_with_schema(&module).unwrap(), json);
    assert!(
        ActionWireEnvelope::from_json_with_schema(
            r#"{"action":"host.ping","payload":{"value":null}}"#,
            &module
        )
        .is_err()
    );
}

#[test]
fn typed_action_layouts_are_published_and_wire_values_keep_exact_payloads() {
    let module = fret_data::parse_blueprint(
        r#"@fret(1)
struct Counters { total: u64, unseen: u64? }
struct Stats { counters: Counters }
action note(String?)
action count(stats: Stats, delta: Int)
export component Main() { row }
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let note = module.action_descriptor("note").unwrap();
    let count = module.action_descriptor("count").unwrap();
    assert_ne!(note.payload_layout_hash(), 0);
    assert_ne!(count.payload_layout_hash(), note.payload_layout_hash());
    let mut actions = ActionInterner::default();
    for (id, payload, json) in [
        (
            "note",
            ActionWirePayload::Payload(UiValue::Null),
            r#"{"action":"note","payload":{"value":null}}"#,
        ),
        (
            "note",
            ActionWirePayload::Payload(UiValue::from("")),
            r#"{"action":"note","payload":{"value":""}}"#,
        ),
    ] {
        let envelope = ActionWireEnvelope::from_json(json).unwrap();
        let id = actions.intern(id);
        let runtime_payload = match &payload {
            ActionWirePayload::NoPayload => None,
            ActionWirePayload::Payload(value) => Some(value.clone()),
            ActionWirePayload::Fields(_) => unreachable!(),
        };
        assert_eq!(envelope.payload, payload);
        assert_eq!(
            ActionWireEnvelope::from_action(&actions, id, runtime_payload).unwrap(),
            envelope,
        );
        assert_eq!(envelope.to_json().unwrap(), json);
    }

    let json = r#"{"action":"count","payload":{"fields":{"delta":-9223372036854775808,"stats":{"counters":{"total":{"$u64":"18446744073709551615"},"unseen":null}}}}}"#;
    let envelope = ActionWireEnvelope::from_json(json).unwrap();
    let ActionWirePayload::Fields(fields) = &envelope.payload else {
        panic!("expected named fields");
    };
    assert_eq!(fields["delta"], UiValue::I64(i64::MIN));
    let counters = fields["stats"].as_object().unwrap()["counters"]
        .as_object()
        .unwrap();
    assert_eq!(counters["total"], UiValue::U64(u64::MAX));
    assert_eq!(counters["unseen"], UiValue::Null);
    assert_eq!(envelope.to_json().unwrap(), json);
    for malformed in [
        r#"{"$u64":"+1"}"#,
        r#"{"$u64":"-0"}"#,
        r#"{"$u64":"01"}"#,
        r#"{"$u64":" 1"}"#,
        r#"{"$u64":"1e2"}"#,
        r#"{"$u64":"18446744073709551616"}"#,
    ] {
        let invalid = json.replace(r#"{"$u64":"18446744073709551615"}"#, malformed);
        assert!(ActionWireEnvelope::from_json(&invalid).is_err());
    }
}

const LEGAL: &str = r#"{"action":"batch","payload":{"fields":{"id":{"$u64":"18446744073709551615"},"values":{"visible":[-9007199254740991,9007199254740991]}}}}"#;
const UNSAFE_INTEGERS: [&str; 3] = [
    "9007199254740992",
    "-9007199254740992",
    "9223372036854775807",
];

#[test]
fn js_safe_wire_checks_dynamic_values_in_both_directions() {
    let envelope = ActionWireEnvelope::from_js_safe_json(LEGAL).unwrap();
    assert_eq!(envelope.to_js_safe_json().unwrap(), LEGAL);
    for integer in UNSAFE_INTEGERS {
        let json = LEGAL.replace("9007199254740991]", &format!("{integer}]"));
        let exact = ActionWireEnvelope::from_json(&json).unwrap();
        assert_eq!(exact.to_json().unwrap(), json);
        assert!(
            matches!(
                ActionWireEnvelope::from_js_safe_json(&json),
                Err(ActionWireError::UnsafeJsInteger)
            ),
            "{json}"
        );
        assert!(
            matches!(
                exact.to_js_safe_json(),
                Err(ActionWireError::UnsafeJsInteger)
            ),
            "{json}"
        );
    }
    let overflow = r#"{"action":"dynamic","payload":{"value":[9223372036854775809]}}"#;
    assert!(matches!(
        ActionWireEnvelope::from_js_safe_json(overflow),
        Err(ActionWireError::UnsafeJsInteger),
    ));
    let mixed = r#"{"action":"dynamic","payload":{"value":["\"9223372036854775809",1e20,-1.25,{"$u64":"18446744073709551615"}]}}"#;
    let native = ActionWireEnvelope::from_json(mixed).unwrap();
    assert_eq!(
        ActionWireEnvelope::from_js_safe_json(mixed).unwrap(),
        native
    );
    assert_eq!(native.to_js_safe_json().unwrap(), native.to_json().unwrap());
}

fn list(values: impl IntoIterator<Item = UiValue>) -> UiValue {
    UiValue::List(values.into_iter().collect())
}

fn action_payloads(
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &mut MountedBundle,
) -> Vec<(String, Option<UiValue>)> {
    store
        .publish_frame(tree, [mount])
        .unwrap()
        .into_actions()
        .map(|event| match event {
            UiAction::Trigger {
                action, payload, ..
            } => (
                store.action_interner().resolve(action).unwrap().into(),
                payload,
            ),
            _ => panic!("expected an action trigger: {event:?}"),
        })
        .collect()
}

#[derive(Default)]
struct Faults(Mutex<Vec<FrameDiagnosticRecord>>);

impl FrameDiagnosticSink for Faults {
    fn on_stage_boundary(
        &self,
        _: TreeId,
        _: u64,
        _: FrameStage,
        records: &[FrameDiagnosticRecord],
    ) {
        self.0.lock().unwrap().extend(
            records
                .iter()
                .copied()
                .filter(|record| matches!(record, FrameDiagnosticRecord::Fault { .. })),
        );
    }
}

#[test]
fn live_bundle_nested_size_without_record_fields() {
    let source = r#"@fret(1)
struct Bounds { width: Size, offset: Length }
enum Resize { Track(Bounds), Named(bounds: Bounds, height: Size?) }
action bounds(Bounds)
action resize(Resize)
action batch(List<Bounds?>)
action pair((Size, Length))
action finished()
export component Main() {
    state width: Size = WIDTH
    button &send {
        on click => {
            let value: Bounds = { width: width, offset: 24px }
            emit bounds(value)
            emit resize(.Track(value))
            emit resize(.Named(bounds: value, height: width))
            emit batch([null, value])
            emit pair((width, 24px))
            emit finished()
        }
    }
}
"#;
    for (sizing, expected) in [
        ("24px", Some(Length::Px(24.0))),
        (".auto", Some(Length::Auto)),
        (".fit", None),
        ("fr(1)", None),
        ("flex_fit(1)", None),
        ("clamp(12px, 24px, 60px)", None),
    ] {
        let source = source.replace("WIDTH", sizing);
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let faults = Arc::new(Faults::default());
        tree.set_diagnostic_sink(Some(faults.clone()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_actions(&["bounds", "resize", "batch", "pair", "finished"]),
            )
            .unwrap();
        let send = mount.named_node("send").unwrap();
        assert!(tree.trigger(send, &EventKind::Click, ChangeSource::Programmatic));
        let mut expected_actions = Vec::new();
        if let Some(width) = expected {
            let width = UiValue::Length(width);
            let offset = UiValue::Length(Length::Px(24.0));
            let bounds = list([width.clone(), offset.clone()]);
            expected_actions.extend([
                ("bounds".into(), Some(bounds.clone())),
                (
                    "resize".into(),
                    Some(list([UiValue::U64(0), bounds.clone()])),
                ),
                (
                    "resize".into(),
                    Some(list([
                        UiValue::U64(1),
                        list([bounds.clone(), width.clone()]),
                    ])),
                ),
                ("batch".into(), Some(list([UiValue::Null, bounds]))),
                ("pair".into(), Some(list([width, offset]))),
            ]);
        }
        expected_actions.push(("finished".into(), None));
        assert_eq!(
            action_payloads(&mut tree, &mut store, &mut mount),
            expected_actions,
            "{sizing}"
        );
        let expected_faults = if expected.is_some() {
            &[][..]
        } else {
            &[
                "value",
                ".Track(value)",
                ".Named(bounds: value, height: width)",
                "[null, value]",
                "(width, 24px)",
            ][..]
        };
        assert!(action_payloads(&mut tree, &mut store, &mut mount).is_empty());
        tree.flush_diagnostics(1, FrameStage::Publication);
        let records = faults.0.lock().unwrap();
        assert_eq!(records.len(), expected_faults.len(), "{sizing}");
        for (record, expression) in records.iter().zip(expected_faults) {
            let FrameDiagnosticRecord::Fault {
                node,
                span: Some(span),
                message,
                ..
            } = record
            else {
                panic!("expected an expression fault with a source span: {record:?}");
            };
            assert_eq!(*node, send);
            assert_eq!(*message, "expression value has an incompatible type");
            assert_eq!(span.file_id, 0);
            assert_eq!(
                source[span.start..span.start + span.len].trim(),
                *expression
            );
        }
    }
}

#[test]
fn direct_presentation_reload_updates_emit_fault_source_offsets() {
    let source = r#"@fret(1)
action resize(Size)
export component Main() {
    state width: Size = .fit
    frame &paint(opacity: 0.5)
    button &send { on click => emit resize(width) }
}
"#;
    let revised = source.replace(
        "    frame &paint(opacity: 0.5)",
        "    // Shift the emit span.\n    frame &paint(opacity: 0.25)",
    );
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let next = FretBundle::compile_single_module(&revised).unwrap();
    let options = BundleMountOptions::default().with_actions(&["resize"]);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let faults = Arc::new(Faults::default());
    tree.set_diagnostic_sink(Some(faults.clone()));
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let send = mount.named_node("send").unwrap();
    let paint = mount.named_node("paint").unwrap();
    let generation = mount.structure_generation();
    let check_fault = |source: &str,
                       frame,
                       tree: &mut UiTree,
                       store: &mut DataStore,
                       mount: &mut MountedBundle| {
        assert!(tree.trigger(send, &EventKind::Click, ChangeSource::Programmatic));
        assert!(action_payloads(tree, store, mount).is_empty());
        tree.flush_diagnostics(frame, FrameStage::Publication);
        let records = std::mem::take(&mut *faults.0.lock().unwrap());
        let [
            FrameDiagnosticRecord::Fault {
                node,
                span: Some(span),
                message,
                ..
            },
        ] = records.as_slice()
        else {
            panic!("expected an emit fault with a source span: {records:?}");
        };
        assert_eq!(*node, send);
        assert_eq!(*message, "expression value has an incompatible type");
        assert_eq!(span.file_id, 0);
        assert_eq!(
            span.start,
            source.find("emit resize(width)").unwrap() + "emit resize(".len()
        );
        assert_eq!(&source[span.start..span.start + span.len], "width");
    };
    check_fault(source, 1, &mut tree, &mut store, &mut mount);
    mount
        .reload(&next, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(mount.named_node("send"), Some(send));
    assert_eq!(tree.style(paint).unwrap().opacity, 0.25);
    check_fault(&revised, 2, &mut tree, &mut store, &mut mount);
}

#[test]
fn shortcut_and_emit_share_size_projection() {
    let cases = [
        ("pixels", "resize(24px)", "resize", Some(Length::Px(24.0))),
        ("auto", "resize(.auto)", "resize", Some(Length::Auto)),
        ("fit", "resize(37px)", "resize", None),
        (
            "nested_pixels",
            "adjust(bounds: { width: 24px })",
            "adjust",
            Some(Length::Px(24.0)),
        ),
        (
            "nested_auto",
            "adjust(bounds: { width: .auto })",
            "adjust",
            Some(Length::Auto),
        ),
        (
            "nested_fit",
            "adjust(bounds: { width: 37px })",
            "adjust",
            None,
        ),
    ];
    let mut source = String::from(
        "@fret(1)\nstruct Bounds { width: Size }\naction resize(Size)\naction adjust(bounds: Bounds)\nkeymap {\n",
    );
    use std::fmt::Write as _;
    for (index, (_, call, ..)) in cases.iter().enumerate() {
        writeln!(source, "    @shortcut(\"F{}\", {call})", index + 1).unwrap();
    }
    source.push_str("}\nexport component Main() { col {\n");
    for (handle, call, ..) in cases {
        writeln!(source, "    button &{handle} {{ on click => emit {call} }}").unwrap();
    }
    source.push_str("} }\n");
    let bundle = bundle_with_legacy_fit_shortcuts(&source);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_actions(&["resize", "adjust"]),
        )
        .unwrap();
    for name in ["resize", "adjust"] {
        let action = store.action_interner_mut().intern(name);
        tree.commands_mut()
            .register(CommandDescriptor::new(action, name));
    }
    for (index, (handle, _, action, length)) in cases.into_iter().enumerate() {
        let button = mount.named_node(handle).unwrap();
        tree.set_control_focus_mode(button, Some(FocusMode::All));
        assert!(tree.set_focus_in(mount.root(), button));
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
        let click = action_payloads(&mut tree, &mut store, &mut mount);
        let key = tree.dispatch(
            mount.root(),
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Function(index as u8 + 1),
                    Modifiers::default(),
                ),
                repeat: false,
            },
            Default::default(),
        );
        let shortcut = action_payloads(&mut tree, &mut store, &mut mount);
        let expected = length.map(|length| {
            let value = UiValue::Length(length);
            let payload = if action == "adjust" {
                UiValue::from(std::collections::BTreeMap::from([(
                    "bounds".into(),
                    list([value]),
                )]))
            } else {
                value
            };
            (action.into(), Some(payload))
        });
        assert_eq!(key.consumed, expected.is_some(), "{handle}");
        assert_eq!(click, expected.into_iter().collect::<Vec<_>>(), "{handle}");
        assert_eq!(shortcut, click, "{handle}");
    }
}

fn bundle_with_legacy_fit_shortcuts(source: &str) -> FretBundle {
    use fret_loader::{
        DOMAIN_CONTENT, FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN, LEN_TAG_PX, SafeBytes, SectionKind,
        TY_SIZE_SPEC_ID, blake3_128_domain,
    };

    // Model a bundle emitted before source validation by replacing the marked Size constants.
    let module = parse_blueprint(source).unwrap().compile(&[]).unwrap();
    let mut bytes = module.fretb_bytes().unwrap().to_vec();
    let profile = Default::default();
    let bundle = FretBundle::from_fretb(&bytes, &profile).unwrap();
    let entry = bundle.section_entry(SectionKind::StringAndSymPool).unwrap();
    let symbols = SafeBytes::new(entry.slice(&bytes).unwrap());
    let count = |offset| symbols.u32_le(offset).unwrap() as usize;
    let start = entry.byte_offset as usize + 32 + 8 * count(0) + count(4) + 4 * count(8);
    let end = start + 24 * count(12);
    let marker = (u64::from(LEN_TAG_PX) << 32) | u64::from(37_f32.to_bits());
    let mut replaced = 0;
    for constant in bytes[start..end].as_chunks_mut::<24>().0 {
        let row = SafeBytes::new(constant);
        if row.u16_le(0) == Some(TY_SIZE_SPEC_ID) && row.u64_le(8) == Some(marker) {
            constant[8..16].copy_from_slice(&(1_u64 << 32).to_le_bytes());
            replaced += 1;
        }
    }
    assert!(replaced > 0);
    let digest = blake3_128_domain(
        DOMAIN_CONTENT,
        &bytes[..FRETB_DIGEST_OFFSET],
        &bytes[FRETB_HEADER_LEN..],
    );
    bytes[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
    FretBundle::from_fretb(&bytes, &profile).unwrap()
}

fn object<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect::<std::collections::BTreeMap<_, _>>()
            .into(),
    )
}

#[test]
fn round_trips_canonical_host_id_and_all_payload_states() {
    let mut interner = ActionInterner::default();
    let action = interner.intern("host.save");
    for (payload, wire) in [
        (None, r#"{"action":"host.save","payload":"absent"}"#),
        (
            Some(UiValue::Null),
            r#"{"action":"host.save","payload":{"value":null}}"#,
        ),
        (
            Some(UiValue::U64(u64::MAX)),
            r#"{"action":"host.save","payload":{"value":{"$u64":"18446744073709551615"}}}"#,
        ),
    ] {
        let envelope = ActionWireEnvelope::from_action(&interner, action, payload).unwrap();
        assert_eq!(envelope.to_json().unwrap(), wire);
        assert_eq!(ActionWireEnvelope::from_json(wire).unwrap(), envelope);
    }
    for malformed in [
        r#"{"action":"host.save","payload":null}"#,
        r#"{"action":"host.save"}"#,
        r#"{"action":"host.save","payload":{"value":null,"value":1}}"#,
        r#"{"action":"host.save","payload":{"value":{"$u64":"01"}}}"#,
        r#"{"action":"host.save","payload":{"value":null,"extra":1}}"#,
    ] {
        assert!(ActionWireEnvelope::from_json(malformed).is_err());
    }
}

#[test]
fn only_canonical_unsigned_wrappers_are_valid_in_dynamic_and_unsigned_positions() {
    let module =
        parse_blueprint("@fret(1)\naction unsigned(u64?)\nexport component Main() { row }")
            .unwrap()
            .compile(&[])
            .unwrap();
    for wrapped in [
        r#"{"$u64":"01"}"#,
        r#"{"$u64":"+1"}"#,
        r#"{"$u64":"18446744073709551616"}"#,
        r#"{"$u64":1}"#,
        r#"{"$u64":"1","other":0}"#,
    ] {
        let typed = format!(r#"{{"action":"unsigned","payload":{{"value":{wrapped}}}}}"#);
        let dynamic = format!(r#"{{"action":"dynamic","payload":{{"value":[{wrapped}]}}}}"#);
        assert!(
            ActionWireEnvelope::from_json_with_schema(&typed, &module).is_err(),
            "{typed}"
        );
        for json in [typed, dynamic] {
            assert!(ActionWireEnvelope::from_json(&json).is_err(), "{json}");
        }
    }
    for (action, value, payload) in [
        (
            "unsigned",
            r#"{"$u64":"18446744073709551615"}"#,
            UiValue::U64(u64::MAX),
        ),
        ("unsigned", "null", UiValue::Null),
    ] {
        let json = format!(r#"{{"action":"{action}","payload":{{"value":{value}}}}}"#);
        let expected = ActionWireEnvelope {
            action: action.into(),
            payload: ActionWirePayload::Payload(payload),
        };
        assert_eq!(
            ActionWireEnvelope::from_json_with_schema(&json, &module).unwrap(),
            expected,
        );
        assert_eq!(expected.to_json_with_schema(&module).unwrap(), json);
    }
    let forged = ActionWireEnvelope {
        action: "dynamic".into(),
        payload: ActionWirePayload::Payload(UiValue::List([object([("$u64", "1".into())])].into())),
    };
    let dynamic = r#"{"action":"dynamic","payload":{"value":[{"$u64":"1"}]}}"#;
    let envelope = ActionWireEnvelope::from_json(dynamic).unwrap();
    assert_eq!(
        envelope.payload,
        ActionWirePayload::Payload(UiValue::List([UiValue::U64(1)].into()))
    );
    assert_eq!(envelope.to_json().unwrap(), dynamic);
    assert!(matches!(
        forged.to_json(),
        Err(ActionWireError::InvalidValue)
    ));
    for invalid in [
        r#"{"action":"unsigned","payload":{"value":1}}"#,
        r#"{"action":"unsigned","payload":"absent"}"#,
    ] {
        assert!(ActionWireEnvelope::from_json_with_schema(invalid, &module).is_err());
    }
}

#[test]
fn length_text_round_trips_every_portable_length_variant() {
    for (length, text) in [
        (Length::Auto, "auto"),
        (Length::Px(10.25), "10.25px"),
        (Length::Percent(37.5), "37.5%"),
        (Length::Vw(3.0), "3vw"),
        (Length::Vh(3.0), "3vh"),
        (Length::Vmin(3.0), "3vmin"),
        (Length::Vmax(3.0), "3vmax"),
        (Length::Rem(3.0), "3rem"),
    ] {
        let logical = UiValue::Length(length);
        let encoded =
            ActionWireEnvelope::encode_payload_with_codec("length-text", logical).unwrap();
        assert_eq!(encoded.as_str(), Some(text));
        assert_eq!(
            ActionWireEnvelope::decode_payload_with_codec("length-text", &encoded),
            Some(UiValue::Length(length)),
        );
    }
    assert!(
        ActionWireEnvelope::encode_payload_with_codec(
            "length-text",
            UiValue::Length(Length::Px(f32::INFINITY)),
        )
        .is_none(),
    );
    for (length, text) in [
        (Length::MinContent, "min-content"),
        (Length::MaxContent, "max-content"),
        (
            Length::SafeInset(fret_core::layout::SafeEdge::Top, 0.0),
            "safe-top+0",
        ),
        (
            Length::SafeInset(fret_core::layout::SafeEdge::Top, 2.0),
            "safe-top+2",
        ),
        (
            Length::SafeInset(fret_core::layout::SafeEdge::InlineEnd, -0.5),
            "safe-end-0.5",
        ),
    ] {
        let logical = UiValue::Length(length);
        assert!(
            ActionWireEnvelope::encode_payload_with_codec("length-text", logical.clone()).is_none()
        );
        assert!(ActionWireEnvelope::decode_payload_with_codec("length-text", &logical).is_none());
        assert!(
            ActionWireEnvelope::decode_payload_with_codec("length-text", &UiValue::from(text))
                .is_none()
        );
    }
}

#[test]
fn layout_calculations_are_rejected_in_both_action_length_domains() {
    const CALC: &str = "calc(25% + 12px)";
    let mut style = fret_core::NodeStyle::default();
    let length = style.calc_length(CALC).unwrap();
    assert!(matches!(length, Length::Calc(_)));
    let module = parse_blueprint(
        "@fret(1)\naction length(Length)\naction size(Size)\nexport component Main() { row }",
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    for (action, allow_auto) in [("length", false), ("size", true)] {
        let json = format!(r#"{{"action":"{action}","payload":{{"value":"{CALC}"}}}}"#);
        assert!(ActionWireEnvelope::from_json_with_schema(&json, &module).is_err());
        for value in [UiValue::from(CALC), UiValue::Length(length)] {
            assert!(ActionWireEnvelope::decode_length_payload(&value, allow_auto).is_none());
            let envelope = ActionWireEnvelope {
                action: action.into(),
                payload: ActionWirePayload::Payload(value),
            };
            assert!(envelope.to_json_with_schema(&module).is_err());
        }
    }
}
