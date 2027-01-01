use fret_bindgen::{BindingPayload, Error, Options, generate};
use fret_core::{ChangeSource, EventKind, UiAction, UiTree, layout::Length};
use fret_data::{
    ActionWireEnvelope, ActionWireError, ActionWirePayload, DataStore, UiValue, parse_blueprint,
    patch::MountOptions,
    runtime::BundleMountOptions,
    schema::{EngineRegistryPins, EngineSchemaManifest},
};
use fret_render::Color;

use super::support;

mod generated {
    include!("../fixtures/typed.rs");
}

use generated::{
    Action, Bindings, Measurement, PlayerStats, Report, Status, ViewModel, ViewModelSyncError,
};

type NarrowRatio = f32;
type LayoutSize = Length;

const SOURCE: &str = include_str!("../fixtures/typed.fret");

fn engine_schema() -> EngineSchemaManifest {
    parse_blueprint(SOURCE)
        .unwrap()
        .compile(&[])
        .unwrap()
        .engine_schema_manifest(
            1,
            EngineRegistryPins {
                intrinsics: "1".repeat(64),
                codecs: "2".repeat(64),
                directives: "3".repeat(64),
                capabilities: "4".repeat(64),
                reflection: "5".repeat(64),
            },
        )
        .unwrap()
}

fn report(status: Status) -> Report {
    Report {
        sequence: u64::MAX,
        status,
        note: None,
        aliases: vec![Some("one".into()), None],
    }
}

#[test]
fn generated_fixture_compiles_and_pins_the_descriptor_schema() {
    let blueprint = parse_blueprint(SOURCE).unwrap();
    let manifest = engine_schema();
    let mut options = Options::default().with(|options| {
        options.engine_schema = Some(manifest.clone());
        options.path_types = [
            ("hud.alpha".into(), "super::NarrowRatio".into()),
            ("hud.scale".into(), "::core::primitive::f32".into()),
            ("hud.optional_alpha".into(), "super::NarrowRatio".into()),
            ("hud.optional_scale".into(), "::core::primitive::f32".into()),
            ("hud.width".into(), "super::LayoutSize".into()),
        ]
        .into();
    });
    let bindings = generate(&blueprint, &options).unwrap();
    support::assert_fixture("typed.rs", &bindings);
    assert_eq!(
        generated::ENGINE_SCHEMA_DIGEST,
        manifest.try_digest().unwrap()
    );
    options.engine_schema.as_mut().unwrap().general_properties = "0".repeat(64);
    assert!(matches!(
        generate(&blueprint, &options),
        Err(Error::EngineSchemaMismatch { .. })
    ));
}

#[test]
fn overrides_report_incompatible_rust_and_fret_types() {
    let blueprint = parse_blueprint(SOURCE).unwrap();
    for (path, rust, abi) in [
        ("report", "bool", "Report"),
        ("report", "(::std::primitive::bool)", "Report"),
        ("hud.width", "f32", "Size"),
        ("hud.optional_alpha", "i64", "Ratio?"),
    ] {
        let error = generate(
            &blueprint,
            &Options::default()
                .with(|options| options.path_types = [(path.to_owned(), rust.to_owned())].into()),
        )
        .unwrap_err();
        assert!(
            matches!(
                &error,
                Error::IncompatiblePathType { path: key, ty, abi: declared }
                    if key == path && ty == rust && declared == abi
            ),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "Rust type {rust:?} is incompatible with Fret ABI type {abi} for path {path:?}"
            )
        );
    }
}

#[test]
fn path_type_overrides_distinguish_known_codecs_from_user_aliases() {
    let blueprint =
        parse_blueprint("@fret(1)\nextern readonly count: Int?\nexport component Main() { row }\n")
            .unwrap();
    for ty in [
        "Option<i64>",
        "std::option::Option<i32>",
        "[f32; 3]",
        "[core::primitive::f32; 0x3]",
    ] {
        let result = generate(
            &blueprint,
            &Options::default()
                .with(|options| options.path_types = [("count".into(), ty.into())].into()),
        );
        assert!(
            matches!(result, Err(Error::IncompatiblePathType { .. })),
            "{ty}: {result:?}"
        );
    }
    let result = generate(
        &blueprint,
        &Options::default().with(|options| {
            options.path_types = [("count".into(), "crate::model::Count".into())].into()
        }),
    );
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn known_ordinal_override_can_read_unit_enum_variants() {
    let blueprint = parse_blueprint(SOURCE).unwrap();
    let output = generate(
        &blueprint,
        &Options::default()
            .with(|options| options.path_types = [("hud.pending".into(), "u64".into())].into()),
    )
    .unwrap();
    assert!(output.code().contains("pub hud_pending: ReadKey<u64>,"));
}

#[test]
fn typed_actions_preserve_absent_nullable_ordinal_and_named_payloads() {
    let fixtures = [
        Action::Pause,
        Action::HudCast(u64::MAX),
        Action::EditorNote(None),
        Action::EditorNote(Some("note".into())),
        Action::HudUpdate(report(Status::Ready)),
        Action::HudUpdate(report(Status::Failed(u64::MAX))),
        Action::HudUpdate(report(Status::Note(None))),
        Action::HudRename {
            gen_: 3,
            name: "new".into(),
        },
    ];
    for action in fixtures {
        let envelope = action.clone().into_envelope().unwrap();
        let json = envelope.to_json().unwrap();
        assert_eq!(
            Action::from_envelope(&ActionWireEnvelope::from_json(&json).unwrap()).unwrap(),
            action
        );
        assert_eq!(Action::from_json(&json).unwrap(), action);
        assert_eq!(Action::from_js_safe_json(&json).unwrap(), action);
    }
    assert_eq!(
        Action::Pause.into_envelope().unwrap().payload,
        ActionWirePayload::NoPayload
    );
    assert_eq!(
        Action::EditorNote(None).into_envelope().unwrap().payload,
        ActionWirePayload::Payload(UiValue::Null)
    );
    assert!(
        matches!(Action::HudRename { gen_: 0, name: "".into() }.into_envelope().unwrap().payload, ActionWirePayload::Fields(fields) if fields.contains_key("gen"))
    );
    let json =
        r#"{"action":"hud.rename","payload":{"fields":{"gen":9007199254740992,"name":"hi"}}}"#;
    assert!(Action::from_json(json).is_ok());
    assert!(matches!(
        Action::from_js_safe_json(json),
        Err(ActionWireError::UnsafeJsInteger)
    ));
}

#[test]
fn typed_decode_rejects_bad_payloads_and_unknown_actions() {
    for (name, value) in [
        ("pause", UiValue::Null),
        ("hud.cast", UiValue::I64(-1)),
        ("hud.update", UiValue::List([UiValue::Null].into())),
        ("editor.note", UiValue::I64(0)),
        (
            "hud.rename",
            UiValue::List([UiValue::I64(0), "wrong wrapper".into()].into()),
        ),
    ] {
        let envelope = ActionWireEnvelope {
            action: name.to_owned(),
            payload: ActionWirePayload::Payload(value),
        };
        assert!(matches!(
            Action::from_envelope(&envelope),
            Err(ActionWireError::InvalidValue)
        ));
    }
    let envelope = ActionWireEnvelope {
        action: "unknown".into(),
        payload: ActionWirePayload::NoPayload,
    };
    assert!(matches!(
        Action::from_envelope(&envelope),
        Err(ActionWireError::UnknownAction)
    ));
    assert!(Status::from_ui_value(&UiValue::U64(99)).is_none());
}

#[test]
fn actions_use_the_named_wire_shapes_and_accept_runtime_payloads() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let cases = [
        (Measurement::Idle, r#""Idle""#),
        (
            Measurement::Track(Length::Rem(1.25)),
            r#"{"Track":"1.25rem"}"#,
        ),
        (
            Measurement::Area {
                width: Length::Auto,
                id: u64::MAX,
            },
            r#"{"Area":{"fields":{"id":{"$u64":"18446744073709551615"},"width":"auto"}}}"#,
        ),
    ];
    for (value, wire) in cases {
        let expected = Action::HudMeasurement(value.clone());
        let json = format!(r#"{{"action":"hud.measurement","payload":{{"value":{wire}}}}}"#);
        let envelope = expected.clone().into_envelope().unwrap();
        assert_eq!(envelope.to_json().unwrap(), json);
        assert_eq!(Action::from_json(&json).unwrap(), expected);
        assert_eq!(Action::from_js_safe_json(&json).unwrap(), expected);
        let decoded = ActionWireEnvelope::from_json_with_schema(&json, &module).unwrap();
        assert_eq!(Action::from_envelope(&decoded).unwrap(), expected);
        let runtime = ActionWireEnvelope {
            action: "hud.measurement".into(),
            payload: ActionWirePayload::Payload(value.into_ui_value().unwrap()),
        };
        assert_eq!(Action::from_envelope(&runtime).unwrap(), expected);
    }

    let stats = PlayerStats {
        measure: Measurement::Track(Length::Px(9.5)),
        sizes: vec![Some(Length::Percent(25.0)), None],
    };
    let expected = Action::HudLayout {
        stats: stats.clone(),
        size: Length::Auto,
        offset: Length::Px(12.5),
    };
    let from_json = r#"{"action":"hud.layout","payload":{"fields":{"offset":12.5,"size":"auto","stats":{"measure":{"Track":"9.5px"},"sizes":["25%",null]}}}}"#;
    let wire = r#"{"action":"hud.layout","payload":{"fields":{"offset":"12.5px","size":"auto","stats":{"measure":{"Track":"9.5px"},"sizes":["25%",null]}}}}"#;
    assert_eq!(Action::from_json(from_json).unwrap(), expected);
    let envelope = expected.clone().into_envelope().unwrap();
    assert_eq!(envelope.to_json().unwrap(), wire);
    let checked = ActionWireEnvelope::from_json_with_schema(wire, &module).unwrap();
    assert_eq!(Action::from_envelope(&checked).unwrap(), expected);
    assert_eq!(Action::from_json(wire).unwrap(), expected);
    assert_eq!(
        PlayerStats::from_ui_value(&stats.clone().into_ui_value().unwrap()),
        Some(stats)
    );
    let ordinal_list = r#"{"action":"hud.layout","payload":{"fields":{"offset":12.5,"size":"auto","stats":[[{"$u64":"1"},"9.5px"],["25%",null]]}}}"#;
    assert_eq!(Action::from_json(ordinal_list).unwrap(), expected);
    for invalid in [
        wire.replace("12.5px", "auto"),
        from_json.replace("12.5", "16777217"),
        wire.replace("Track", "Unknown"),
        wire.replace("\"sizes\"", "\"extra\""),
    ] {
        assert!(
            matches!(
                Action::from_json(&invalid),
                Err(ActionWireError::InvalidValue)
            ),
            "{invalid}"
        );
    }
    assert!(Action::from_json(r#"{"action":"hud.measurement","payload":{"value":{"Area":{"width":"auto","id":{"$u64":"0"}}}}}"#).is_err());
}

#[test]
fn live_bundle_emits_portable_size_payloads_through_both_wire_paths() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_actions(generated::HOST_ACTION_NAMES)
                .with_extern_paths(&bindings.paths.extern_paths())
                .with(|options| options.host_schema_hash = Some(generated::HOST_SCHEMA_HASH)),
        )
        .unwrap();

    for (handle, expected) in [
        ("resize_auto", Some(Length::Auto)),
        ("resize_pixels", Some(Length::Px(24.0))),
        ("resize_fit", None),
    ] {
        let node = mount.named_node(handle).unwrap();
        assert!(tree.trigger(node, &EventKind::Click, ChangeSource::Programmatic));
        let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
        let mut actions = batch.into_actions();
        let Some(length) = expected else {
            assert!(actions.next().is_none(), "{handle}");
            continue;
        };
        let event = actions.next().unwrap();
        assert!(actions.next().is_none(), "{handle}");
        let UiAction::Trigger {
            action, payload, ..
        } = &event
        else {
            panic!("expected an authored resize action");
        };
        assert_eq!(*payload, Some(UiValue::Length(length)));
        let expected = Action::Resize(length);
        assert_eq!(bindings.decode_action(&event), Some(expected.clone()));

        let schema_envelope = ActionWireEnvelope::from_action_with_schema(
            store.action_interner(),
            *action,
            payload.clone(),
            &module,
        )
        .unwrap();
        let schema_json = schema_envelope.to_json_with_schema(&module).unwrap();
        let binding_json = bindings
            .action_envelope(&store, &event)
            .unwrap()
            .unwrap()
            .to_json()
            .unwrap();
        assert_eq!(schema_json, binding_json);
        assert_eq!(Action::from_json(&schema_json).unwrap(), expected);
        assert_eq!(
            ActionWireEnvelope::from_json_with_schema(&binding_json, &module).unwrap(),
            schema_envelope
        );
    }
}

#[test]
fn nested_schema_and_bindgen_emit_identical_json() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_actions(generated::HOST_ACTION_NAMES)
                .with_extern_paths(&bindings.paths.extern_paths())
                .with(|options| options.host_schema_hash = Some(generated::HOST_SCHEMA_HASH)),
        )
        .unwrap();
    assert!(tree.trigger(
        mount.named_node("layout").unwrap(),
        &EventKind::Click,
        ChangeSource::Programmatic
    ));
    let events = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let expected = [
        (
            Action::HudLayout {
                stats: PlayerStats {
                    measure: Measurement::Track(Length::Px(24.0)),
                    sizes: vec![
                        Some(Length::Px(24.0)),
                        Some(Length::Auto),
                        None,
                        Some(Length::Percent(50.0)),
                    ],
                },
                size: Length::Auto,
                offset: Length::Rem(2.0),
            },
            r#"{"action":"hud.layout","payload":{"fields":{"offset":"2rem","size":"auto","stats":{"measure":{"Track":"24px"},"sizes":["24px","auto",null,"50%"]}}}}"#,
        ),
        (
            Action::HudMeasurement(Measurement::Area {
                width: Length::Percent(50.0),
                id: 1,
            }),
            r#"{"action":"hud.measurement","payload":{"value":{"Area":{"fields":{"id":{"$u64":"1"},"width":"50%"}}}}}"#,
        ),
        (
            Action::HudMeasurement(Measurement::Offset(None)),
            r#"{"action":"hud.measurement","payload":{"value":{"Offset":null}}}"#,
        ),
        (
            Action::HudMeasurement(Measurement::Idle),
            r#"{"action":"hud.measurement","payload":{"value":"Idle"}}"#,
        ),
        (
            Action::Pair((Length::Auto, Length::Px(24.0))),
            r#"{"action":"pair","payload":{"value":["auto","24px"]}}"#,
        ),
    ];
    assert_eq!(events.len(), expected.len());
    for (event, (typed, json)) in events.iter().zip(expected) {
        let UiAction::Trigger {
            action, payload, ..
        } = event
        else {
            panic!("expected a host action, got {event:?}");
        };
        let schema = ActionWireEnvelope::from_action_with_schema(
            store.action_interner(),
            *action,
            payload.clone(),
            &module,
        )
        .unwrap();
        let schema_json = schema.to_json_with_schema(&module).unwrap();
        let binding_json = bindings
            .action_envelope(&store, event)
            .unwrap()
            .unwrap()
            .to_json()
            .unwrap();
        assert_eq!(schema_json, binding_json);
        assert_eq!(schema_json, json);
        assert_eq!(bindings.decode_action(event), Some(typed.clone()));
        let decoded = ActionWireEnvelope::from_json_with_schema(&schema_json, &module).unwrap();
        assert_eq!(Action::from_envelope(&decoded).unwrap(), typed);
        assert_eq!(decoded.to_json_with_schema(&module).unwrap(), binding_json);
    }

    let ordinal =
        r#"{"action":"hud.measurement","payload":{"value":[{"$u64":"2"},["50%",{"$u64":"1"}]]}}"#;
    let schema = ActionWireEnvelope::from_json_with_schema(ordinal, &module).unwrap();
    let binding = Action::from_json(ordinal).unwrap();
    assert_eq!(Action::from_envelope(&schema).unwrap(), binding);
    assert_eq!(
        schema.to_json_with_schema(&module).unwrap(),
        binding.into_envelope().unwrap().to_json().unwrap()
    );
}

#[test]
fn direct_runtime_lengths_and_sizes_canonicalize_like_bindgen() {
    fn record<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
        UiValue::from(std::collections::BTreeMap::from(
            fields.map(|(name, value)| (name.into(), value)),
        ))
    }

    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let mut store = DataStore::new();
    Bindings::bind(&bundle, &mut store).unwrap();
    let actions = store.action_interner();
    let pixels = Length::Px(24.0);
    for raw in [UiValue::I64(24), UiValue::from("24dp")] {
        for (name, value, expected) in [
            ("resize", raw.clone(), Action::Resize(pixels)),
            (
                "optional_length",
                raw.clone(),
                Action::OptionalLength(Some(pixels)),
            ),
            (
                "hud.layout",
                record([
                    ("size", raw.clone()),
                    ("offset", raw.clone()),
                    (
                        "stats",
                        record([
                            ("measure", record([("Track", raw.clone())])),
                            ("sizes", UiValue::from(vec![raw.clone(), UiValue::Null])),
                        ]),
                    ),
                ]),
                Action::HudLayout {
                    size: pixels,
                    offset: pixels,
                    stats: PlayerStats {
                        measure: Measurement::Track(pixels),
                        sizes: vec![Some(pixels), None],
                    },
                },
            ),
            (
                "pair",
                UiValue::from(vec![raw.clone(), raw.clone()]),
                Action::Pair((pixels, pixels)),
            ),
        ] {
            let envelope = ActionWireEnvelope::from_action_with_schema(
                actions,
                actions.lookup(name).unwrap(),
                Some(value),
                &module,
            )
            .unwrap();
            assert_eq!(Action::from_envelope(&envelope).unwrap(), expected);
            assert_eq!(
                envelope.to_json_with_schema(&module).unwrap(),
                expected.into_envelope().unwrap().to_json().unwrap(),
                "{name}: {raw:?}",
            );
        }
    }
}

#[test]
fn length_and_size_json_have_the_same_domain_in_schema_and_generated_bindings() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let check = |json: &str, expected: Option<Action>| {
        let schema = ActionWireEnvelope::from_json_with_schema(json, &module);
        let value = ActionWireEnvelope::from_json(json).unwrap();
        assert_eq!(Action::from_json(json).ok(), expected, "{json}");
        assert_eq!(Action::from_envelope(&value).ok(), expected, "{json}");
        assert_eq!(schema.is_ok(), expected.is_some(), "{json}: {schema:?}");
        if let Some(expected) = expected {
            let schema = schema.unwrap();
            assert_eq!(Action::from_envelope(&schema).unwrap(), expected);
            let schema_json = schema.to_json_with_schema(&module).unwrap();
            let binding_json = expected.clone().into_envelope().unwrap().to_json().unwrap();
            assert_eq!(schema_json, binding_json);
            assert_eq!(Action::from_json(&schema_json).unwrap(), expected);
            let decoded =
                ActionWireEnvelope::from_json_with_schema(&binding_json, &module).unwrap();
            assert_eq!(Action::from_envelope(&decoded).unwrap(), expected);
        }
    };
    for (literal, length, size) in [
        (r#""24px""#, Some(Length::Px(24.0)), Some(Length::Px(24.0))),
        (r#""24dp""#, Some(Length::Px(24.0)), Some(Length::Px(24.0))),
        (r#""2rem""#, Some(Length::Rem(2.0)), Some(Length::Rem(2.0))),
        (r#""3vw""#, Some(Length::Vw(3.0)), Some(Length::Vw(3.0))),
        (r#""4vh""#, Some(Length::Vh(4.0)), Some(Length::Vh(4.0))),
        (
            r#""5vmin""#,
            Some(Length::Vmin(5.0)),
            Some(Length::Vmin(5.0)),
        ),
        (
            r#""6vmax""#,
            Some(Length::Vmax(6.0)),
            Some(Length::Vmax(6.0)),
        ),
        (
            r#""25%""#,
            Some(Length::Percent(25.0)),
            Some(Length::Percent(25.0)),
        ),
        ("12.5", Some(Length::Px(12.5)), Some(Length::Px(12.5))),
        (r#""auto""#, None, Some(Length::Auto)),
        ("null", None, None),
        (r#""min-content""#, None, None),
        (r#""max-content""#, None, None),
        (r#""safe-top+2""#, None, None),
        (r#""calc(25% + 12px)""#, None, None),
        (r#"".fit""#, None, None),
        (r#""1fr""#, None, None),
        (r#""flex_fit(1)""#, None, None),
        (r#""clamp(12px, 25%, 60px)""#, None, None),
        ("16777217", None, None),
    ] {
        let nullable_length = if literal == "null" {
            Some(None)
        } else {
            length.map(Some)
        };
        let nullable_size = if literal == "null" {
            Some(None)
        } else {
            size.map(Some)
        };
        check(
            &format!(r#"{{"action":"resize","payload":{{"value":{literal}}}}}"#),
            size.map(Action::Resize),
        );
        check(
            &format!(r#"{{"action":"optional_length","payload":{{"value":{literal}}}}}"#),
            nullable_length.map(Action::OptionalLength),
        );
        for (stats, expected) in [
            (
                format!(r#"{{"measure":{{"Offset":{literal}}},"sizes":["auto",null]}}"#),
                nullable_length.map(|offset| PlayerStats {
                    measure: Measurement::Offset(offset),
                    sizes: vec![Some(Length::Auto), None],
                }),
            ),
            (
                format!(r#"[[{{"$u64":"3"}},"24px"],[{literal},"25%"]]"#),
                nullable_size.map(|size| PlayerStats {
                    measure: Measurement::Offset(Some(Length::Px(24.0))),
                    sizes: vec![size, Some(Length::Percent(25.0))],
                }),
            ),
        ] {
            check(
                &format!(
                    r#"{{"action":"hud.layout","payload":{{"fields":{{"stats":{stats},"size":"auto","offset":0}}}}}}"#
                ),
                expected.map(|stats| Action::HudLayout {
                    stats,
                    size: Length::Auto,
                    offset: Length::Px(0.0),
                }),
            );
        }
    }
    for length in [
        Length::MinContent,
        Length::MaxContent,
        Length::SafeInset(fret_core::layout::SafeEdge::Top, 2.0),
    ] {
        assert!(Action::Resize(length).into_envelope().is_err());
        assert!(
            Action::OptionalLength(Some(length))
                .into_envelope()
                .is_err()
        );
    }
}

#[test]
fn color_actions_keep_runtime_values_and_reject_json_envelopes() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let color = Color::from_linear(0.25, 0.5, 0.75, 1.0);
    let style = generated::Clone {
        copy: generated::Copy { active: true },
    };
    let style_value = style.clone().into_ui_value().unwrap();
    assert_eq!(
        generated::Clone::from_ui_value(&style_value),
        Some(style.clone())
    );
    let mut cases = vec![
        (
            bindings.actions.choose,
            UiValue::Color(color),
            Action::Choose(color),
        ),
        (
            bindings.actions.tint,
            UiValue::List([style_value, UiValue::Color(color)].into()),
            Action::Tint { style, color },
        ),
    ];
    for paint in [
        generated::Paint::Flat(color),
        generated::Paint::Layer(generated::Some { color }),
        generated::Paint::Stack {
            colors: vec![None, Some(color)],
        },
    ] {
        let payload = generated::Option { paint: Some(paint) };
        let value = payload.clone().into_ui_value().unwrap();
        assert_eq!(
            generated::Option::from_ui_value(&value),
            Some(payload.clone())
        );
        cases.push((bindings.actions.paint, value, Action::Paint(payload)));
    }
    for (id, payload, action) in cases {
        tree.emit_trigger(
            mount.root(),
            id,
            Some(payload),
            ChangeSource::Programmatic,
            Default::default(),
        );
        let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
        let mut events = batch.into_actions();
        let event = events.next().unwrap();
        assert!(events.next().is_none());
        assert_eq!(bindings.decode_action(&event), Some(action.clone()));
        assert!(matches!(
            bindings.action_envelope(&store, &event),
            Err(ActionWireError::InvalidValue)
        ));
        let envelope = action.into_envelope();
        assert!(matches!(&envelope, Err(ActionWireError::InvalidValue)));
        assert!(matches!(
            envelope.and_then(|value| value.to_json()),
            Err(ActionWireError::InvalidValue)
        ));
    }
    for paint in [None, Some(generated::Paint::Stack { colors: vec![None] })] {
        let action = Action::Paint(generated::Option { paint });
        let json = action.clone().into_envelope().unwrap().to_json().unwrap();
        assert_eq!(Action::from_json(&json).unwrap(), action);
    }
}

#[test]
fn view_model_resyncs_external_writes_and_validates_top_level_ratios() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let mut store = DataStore::new();
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let mut model = ViewModel::bind(&bundle, &mut store).unwrap();
    let alpha = bindings.paths.hud_alpha;
    let scale = bindings.paths.hud_scale;
    assert!(!alpha.set(&mut store, 1.01));
    let below_zero: NarrowRatio = -0.01;
    assert!(!alpha.set(&mut store, below_zero));
    assert!(!scale.set(&mut store, -0.1));
    assert!(!scale.set(&mut store, f32::INFINITY));
    model.set_hud_alpha(1.01);
    assert_eq!(
        model.sync_to_store(&mut store),
        Err(ViewModelSyncError::Rejected(alpha.id()))
    );
    model.set_hud_alpha(0.25);
    model.set_hud_scale(1.5);
    assert_eq!(model.sync_to_store(&mut store), Ok(2));
    assert_eq!(alpha.get(&store), Some(0.25));
    assert_eq!(scale.get(&store), Some(1.5));

    assert!(alpha.set(&mut store, 0.75));
    model.set_hud_scale(2.0);
    assert_eq!(
        model.sync_from_store(&DataStore::new()),
        Err(ViewModelSyncError::WrongStore)
    );
    model.sync_from_store(&store).unwrap();
    model.set_hud_alpha(0.25);
    assert_eq!(model.sync_to_store(&mut store), Ok(2));
    assert_eq!(alpha.get(&store), Some(0.25));
    assert_eq!(scale.get(&store), Some(2.0));

    assert!(alpha.set(&mut store, 0.75));
    model.set_hud_scale(1.25);
    model.invalidate();
    model.set_hud_alpha(0.25);
    assert_eq!(model.sync_to_store(&mut store), Ok(2));
    assert_eq!(alpha.get(&store), Some(0.25));
    assert_eq!(scale.get(&store), Some(1.25));
}

#[test]
fn view_model_detects_signed_zero_in_nullable_paths_and_nested_records() {
    let bundle = support::bundle(&parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap());
    let mut store = DataStore::new();
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let mut model = ViewModel::bind(&bundle, &mut store).unwrap();
    for (zero, changed) in [(0.0_f32, 2), (-0.0, 2), (-0.0, 0), (0.0, 2), (0.0, 0)] {
        model.set_hud_optional_scale(Some(zero));
        model.set_hud_player(PlayerStats {
            measure: Measurement::Area {
                width: Length::Px(zero),
                id: 1,
            },
            sizes: vec![Some(Length::Px(zero))],
        });
        assert_eq!(model.sync_to_store(&mut store), Ok(changed));
        let scale = bindings
            .paths
            .hud_optional_scale
            .get(&store)
            .flatten()
            .unwrap();
        assert_eq!(scale.to_bits(), zero.to_bits());
        let player = bindings.paths.hud_player.get(&store).unwrap();
        let Measurement::Area {
            width: Length::Px(width),
            ..
        } = player.measure
        else {
            panic!("expected a pixel width");
        };
        assert_eq!(width.to_bits(), zero.to_bits());
    }
}

#[test]
fn ratio_overrides_keep_the_authored_domain_before_and_after_mount() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let (alpha, scale) = (bindings.paths.hud_alpha, bindings.paths.hud_scale);
    // An unchecked store write can round to 1.0 in f32. Validate before narrowing.
    assert!(store.set(alpha.id(), UiValue::F64(1.0_f64.next_up())));
    assert!(store.set(scale.id(), UiValue::F64(-0.01)));
    assert_eq!(alpha.get(&store), None);
    assert_eq!(scale.get(&store), None);
    {
        let mut writer = bindings.paths.writer(&mut store);
        assert_eq!(writer.get_hud_alpha(), None);
        assert_eq!(writer.get_hud_scale(), None);
        assert!(writer.set_hud_alpha(0.5_f32));
        assert!(writer.set_hud_scale(2.0_f32));
    }
    let mut model = ViewModel::bind(&bundle, &mut store).unwrap();
    let mut mount = None;
    for mounted in [false, true] {
        if mounted {
            mount = Some(
                module
                    .mount(&mut tree, &mut store, "Main", MountOptions::default())
                    .unwrap(),
            );
        }
        {
            let mut writer = bindings.paths.writer(&mut store);
            assert!(!writer.set_hud_alpha(1.25));
            assert!(!writer.set_hud_scale(f32::NAN));
            assert_eq!(writer.get_hud_alpha(), Some(0.5));
            assert_eq!(writer.get_hud_scale(), Some(2.0));
        }
        model.sync_from_store(&store).unwrap();
        model.set_hud_scale(-0.25);
        assert_eq!(
            model.sync_to_store(&mut store),
            Err(ViewModelSyncError::Rejected(scale.id()))
        );
        model.set_hud_scale(3.5);
        assert_eq!(model.sync_to_store(&mut store), Ok(1));
        assert_eq!(scale.get(&store), Some(3.5));
        assert!(scale.set(&mut store, 2.0));
        assert_eq!(alpha.get(&store), Some(0.5));
    }
    let _ = mount.unwrap().unmount(&mut tree, &mut store);
}

#[test]
fn nullable_ratio_overrides_validate_values_and_round_trip_null() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let alpha = bindings.paths.hud_optional_alpha;
    let scale = bindings.paths.hud_optional_scale;
    assert!(store.set(alpha.id(), UiValue::F64(1.0_f64.next_up())));
    assert!(store.set(scale.id(), UiValue::F64(-0.5)));
    assert_eq!(alpha.get(&store), None);
    assert_eq!(scale.get(&store), None);

    let mut model = ViewModel::bind(&bundle, &mut store).unwrap();
    let mut mount = None;
    for mounted in [false, true] {
        if mounted {
            mount = Some(
                module
                    .mount(&mut tree, &mut store, "Main", MountOptions::default())
                    .unwrap(),
            );
        }
        {
            let mut writer = bindings.paths.writer(&mut store);
            assert!(writer.set_hud_optional_alpha(Some(0.5)));
            assert!(writer.set_hud_optional_scale(Some(1.25)));
            assert!(!writer.set_hud_optional_alpha(Some(1.25)));
            assert!(!writer.set_hud_optional_scale(Some(-0.5)));
            assert_eq!(writer.get_hud_optional_alpha(), Some(Some(0.5)));
            assert_eq!(writer.get_hud_optional_scale(), Some(Some(1.25)));
            assert!(writer.set_hud_optional_alpha(None));
            assert!(writer.set_hud_optional_scale(None));
            assert_eq!(writer.get_hud_optional_alpha(), Some(None));
            assert_eq!(writer.get_hud_optional_scale(), Some(None));
        }

        model.sync_from_store(&store).unwrap();
        model.set_hud_optional_alpha(Some(1.25));
        assert_eq!(
            model.sync_to_store(&mut store),
            Err(ViewModelSyncError::Rejected(alpha.id()))
        );
        model.set_hud_optional_alpha(None);
        model.set_hud_optional_scale(Some(-0.5));
        assert_eq!(
            model.sync_to_store(&mut store),
            Err(ViewModelSyncError::Rejected(scale.id()))
        );
        assert_eq!(alpha.get(&store), Some(None));
        assert_eq!(scale.get(&store), Some(None));

        model.set_hud_optional_alpha(Some(0.75));
        model.set_hud_optional_scale(Some(2.0));
        assert_eq!(model.sync_to_store(&mut store), Ok(2));
        assert_eq!(alpha.get(&store), Some(Some(0.75)));
        assert_eq!(scale.get(&store), Some(Some(2.0)));
        model.set_hud_optional_alpha(None);
        model.set_hud_optional_scale(None);
        assert_eq!(model.sync_to_store(&mut store), Ok(2));
        assert_eq!(alpha.get(&store), Some(None));
        assert_eq!(scale.get(&store), Some(None));
    }
    let _ = mount.unwrap().unmount(&mut tree, &mut store);
}

#[test]
fn schema_mismatch_is_rejected_before_interning_and_source_matches_binary() {
    let source = parse_blueprint(SOURCE).unwrap();
    let generated = generate(&source, &Options::default()).unwrap();
    let module = source.compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    assert_eq!(
        generated.manifest().schema_hash(),
        bundle.header().binding_hash
    );
    assert!(
        matches!(generated.manifest().actions()["hud.rename"], BindingPayload::NamedFields(ref fields) if fields[0].name() == "gen")
    );
    Bindings::verify_schema(&bundle).unwrap();

    let changed = SOURCE.replace("action cast_skill(u64)", "action cast_skill(Int)");
    let changed = support::bundle(&parse_blueprint(&changed).unwrap().compile(&[]).unwrap());
    let mut store = DataStore::new();
    let error = Bindings::bind(&changed, &mut store).unwrap_err();
    assert_eq!(error.expected, generated::HOST_SCHEMA_HASH);
    assert_eq!(error.actual, changed.header().binding_hash);
    assert!(store.find_path("report").is_none());
}

#[test]
fn extern_size_accepts_max_content_through_accessors_and_the_view_model() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let width = bindings.paths.hud_width;
    let mut model = ViewModel::bind(&bundle, &mut store).unwrap();
    assert!(store.set(width.id(), UiValue::from("auto")));
    assert_eq!(width.get(&store), None);
    assert!(store.set(width.id(), UiValue::Length(Length::MinContent)));
    assert_eq!(width.get(&store), None);
    let mut writer = bindings.paths.writer(&mut store);
    assert!(writer.set_hud_width(Length::Auto));
    assert_eq!(writer.get_hud_width(), Some(Length::Auto));
    assert!(!writer.set_hud_width(Length::MinContent));
    assert!(!writer.set_hud_width(Length::Px(f32::INFINITY)));
    assert_eq!(writer.get_hud_width(), Some(Length::Auto));
    assert!(writer.set_hud_width(Length::MaxContent));
    assert_eq!(writer.get_hud_width(), Some(Length::MaxContent));
    assert!(writer.set_hud_width(Length::Px(12.0)));
    model.set_hud_width(Length::MaxContent);
    assert_eq!(model.sync_to_store(&mut store), Ok(1));
    assert_eq!(
        store.get(width.id()),
        Some(&UiValue::Length(Length::MaxContent))
    );
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_actions(generated::HOST_ACTION_NAMES)
                .with_extern_paths(&bindings.paths.extern_paths())
                .with(|options| options.host_schema_hash = Some(generated::HOST_SCHEMA_HASH)),
        )
        .unwrap();
    let sizing = |name| tree.style(mount.named_node(name).unwrap()).unwrap().w;
    assert_eq!(sizing("model_width"), sizing("fit_width"));
    assert!(sizing("model_width").is_some());
    assert!(
        !bindings
            .paths
            .writer(&mut store)
            .set_hud_width(Length::MinContent)
    );
    model.set_hud_width(Length::Px(f32::NAN));
    assert_eq!(
        model.sync_to_store(&mut store),
        Err(ViewModelSyncError::Rejected(width.id()))
    );
    assert_eq!(width.get(&store), Some(Length::MaxContent));
    assert!(Action::Resize(Length::MaxContent).into_envelope().is_err());
}

#[test]
fn typed_view_model_and_live_action_use_the_same_record_codec() {
    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let mut model = ViewModel::bind(&bundle, &mut store).unwrap();
    let report = report(Status::Failed(42));
    model.set_report(report.clone());
    model.set_hud_pending(None);
    assert_eq!(model.sync_to_store(&mut store), Ok(1));
    assert_eq!(bindings.paths.report.get(&store), Some(report.clone()));
    let mut mount = module
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let node = mount.named_node("update").unwrap();
    assert!(tree.trigger(node, &EventKind::Click, ChangeSource::Programmatic));
    let events: Vec<_> = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .into_actions()
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(
        bindings.decode_action(&events[0]),
        Some(Action::HudUpdate(report.clone()))
    );
    let envelope = bindings
        .action_envelope(&store, &events[0])
        .unwrap()
        .unwrap();
    assert_eq!(
        Action::from_envelope(&envelope).unwrap(),
        Action::HudUpdate(report)
    );
}

#[test]
fn keyed_table_uses_nonzero_handle_codec() {
    let blueprint = parse_blueprint(
        r#"@fret(1)
struct CommandStrokes { id: RowKey, strokes: List<String> }
extern readonly sequences: KeyedTable<RowKey, CommandStrokes>?
export component Main() { row }
"#,
    )
    .unwrap();
    let (code, _, _) = generate(&blueprint, &Options::default())
        .unwrap()
        .into_parts();
    assert!(code.contains("::fret_data::KeyedTableId"), "{code}");
    assert!(code.contains("KeyedTableId::from_raw(*id)"));
    assert!(code.contains("::U64(value.get())"));
    assert!(!code.contains("(u64, CommandStrokes)"));
}
