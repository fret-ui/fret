use fret_bindgen::{BindingPayload, Error, Options, generate};
use fret_core::{ChangeSource, EventKind, UiTree, layout::Length};
use fret_data::{
    ActionWireEnvelope, ActionWireError, ActionWirePayload, DataStore, UiValue, parse_blueprint,
    patch::MountOptions,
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
    let mut options = Options {
        engine_schema: Some(manifest.clone()),
        path_types: [
            ("hud.alpha".into(), "super::NarrowRatio".into()),
            ("hud.scale".into(), "::core::primitive::f32".into()),
            ("hud.optional_alpha".into(), "super::NarrowRatio".into()),
            ("hud.optional_scale".into(), "::core::primitive::f32".into()),
        ]
        .into(),
        ..Options::default()
    };
    let bindings = generate(&blueprint, &options).unwrap();
    support::assert_fixture("typed.rs", &bindings);
    assert_eq!(generated::ENGINE_SCHEMA_DIGEST, manifest.digest());
    options.engine_schema.as_mut().unwrap().general_properties = "0".repeat(64);
    assert!(matches!(
        generate(&blueprint, &options),
        Err(Error::EngineSchemaMismatch { .. })
    ));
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
    assert_eq!(generated.manifest.schema_hash, bundle.header().binding_hash);
    assert!(
        matches!(generated.manifest.actions["hud.rename"], BindingPayload::NamedFields(ref fields) if fields[0].name == "gen")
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
