use super::*;
use fret_render::color::{Gamut, Oklch, measure_contrast};

fn wide_skin() -> Skin {
    let mut skin = Skin::with_source(
        &SKIN
            .replace("as part okhsl_tab", "as part oklch_tab")
            .replace("as part linear_tab", "as part map_srgb"),
    );
    skin.click("perceptual");
    assert!(skin.picker.picker().is_oklch());
    skin
}

#[test]
fn oklch_is_additive_and_sdr_preview_preserves_hdr() {
    let mut picker = ColorPicker::new(HDR).unwrap();
    for plane in [ColorPlane::Sv, ColorPlane::Okhsl] {
        picker.set_plane(plane);
        let old = picker.coordinates();
        picker.set_oklch(true);
        assert_eq!(picker.plane(), plane);
        assert_eq!(
            picker.wide_view().display_swatch(),
            Color::from_linear(1., 0.5, 0.25, 0.4)
        );
        let view = picker.wide_view().oklch();
        assert_eq!(view, Oklch::from_linear_rgb(Gamut::Srgb, [1., 0.25, 0.125]));
        picker.set_oklch(false);
        assert_eq!(picker.coordinates(), old);
        assert_eq!(picker.linear(), HDR);
    }
}

#[test]
fn oklch_p3_boundary_cusps_and_markers_mirror_in_rtl() {
    let mut picker = ColorPicker::new(HDR).unwrap();
    picker.set_oklch(true);
    for hue in [10., 65., 147., 270.] {
        picker.set_coordinates([hue, 0.4, 0.65]).unwrap();
        let view = picker.wide_view();
        close_to(view.marker(true)[0], 0.6, 1e-5);
        close_to(view.marker(false)[1], 0.35, 1e-5);
        for gamut in [Gamut::Srgb, Gamut::DisplayP3] {
            let [x, y] = view.cusp(gamut, false);
            assert!(x > 0. && y > 0. && y < 1.);
            close_to(view.cusp(gamut, true)[0], 1. - x, 1e-7);
            close_to(view.boundary(gamut, 1. - y, false)[0], x, 1e-4);
            close_to(
                view.boundary(gamut, 0.65, true)[0] + view.boundary(gamut, 0.65, false)[0],
                1.,
                1e-8,
            );
        }
        assert!(
            view.boundary(Gamut::DisplayP3, 0.65, false)[0]
                > view.boundary(Gamut::Srgb, 0.65, false)[0]
        );
    }
}

#[test]
fn p3_mapping_keeps_extended_primaries_exposure_and_alpha() {
    let mut picker = ColorPicker::new(HDR).unwrap();
    picker.set_oklch(true);
    picker.set_coordinates([145., 0.95, 0.7]).unwrap();
    assert!(!picker.wide_view().in_gamut(Gamut::DisplayP3));
    picker.map_gamut(Gamut::DisplayP3).unwrap();
    assert!(picker.wide_view().in_gamut(Gamut::DisplayP3));
    assert!(!picker.wide_view().in_gamut(Gamut::Srgb));
    picker.map_gamut(Gamut::Srgb).unwrap();
    assert!(picker.wide_view().in_gamut(Gamut::Srgb));
    assert_eq!(picker.exposure().ev(), 1.);
    assert_eq!(picker.linear().a, HDR.a);
}

#[test]
fn wcag_apca_unavailable_for_missing_or_translucent_background() {
    let mut picker = ColorPicker::new(HDR).unwrap();
    for bg in [None, Some(Color::from_linear(1., 1., 1., 0.999))] {
        picker.set_reference_background(bg);
        assert!(picker.wide_view().contrast().is_none());
        assert!(
            picker
                .wide_view()
                .suggest_lightness(Gamut::Srgb, 4.5, None)
                .is_none()
        );
    }
}

#[test]
fn wcag_signed_apca_and_linear_alpha_match_plan_85() {
    let black = Color::from_linear(0., 0., 0., 1.);
    let white = Color::from_linear(1., 1., 1., 1.);
    for (fg, bg, sign) in [(black, white, 1.), (white, black, -1.)] {
        let mut picker = ColorPicker::new(fg).unwrap();
        picker.set_reference_background(Some(bg));
        let report = picker.wide_view().contrast().unwrap();
        close_to(report.wcag_ratio, 21., 1e-5);
        assert!(report.apca_lc * sign > 100.);
        picker.replace_color(HDR).unwrap();
        assert_eq!(
            picker.wide_view().contrast(),
            measure_contrast(HDR, bg, None)
        );
    }
}

#[test]
fn oklch_preview_rejects_confirmed_overwrite_and_cancel_restores_hdr() {
    let mut skin = wide_skin();
    let point = skin.point(skin.node("sheet"), 0.42, 0.45);
    skin.pointer(PointerPhase::Down(PointerButton::Primary), point);
    let draft = skin.color();
    assert_ne!(draft, HDR);
    assert!(
        !skin
            .picker
            .sync_confirmed_color(&mut skin.tree, &mut skin.store, HDR)
            .unwrap()
    );
    assert_eq!(skin.color(), draft);
    skin.key(KeyCode::Escape);
    assert_eq!(skin.color(), HDR);
    assert_eq!(skin.picker.picker().exposure().ev(), 1.);
}

#[test]
fn oklch_drag_commits_one_inspector_undo_transaction() {
    let mut skin = wide_skin();
    let mut targets = Tints([Tint::new(HDR), Tint::new(HDR)]);
    let mut inspector = InspectorController::default();
    inspector.set_selection(DOCUMENT, [TargetId(0), TargetId(1)]);
    inspector.refresh(&targets);
    let target = inspector
        .capture_color_target("tint", &skin.tree, &skin.mount, skin.picker.parts().root())
        .unwrap();
    let mut history = EditHistory::<DocumentEdit>::default();
    for (phase, x) in [
        (PointerPhase::Down(PointerButton::Primary), 0.1),
        (PointerPhase::Move([5., 0.]), 0.15),
        (PointerPhase::Up(PointerButton::Primary), 0.2),
    ] {
        let point = skin.point(skin.node("sheet"), x, 0.35);
        skin.pointer(phase, point);
        skin.picker
            .settle_inspector_edits(
                &mut skin.tree,
                &mut skin.store,
                &skin.mount,
                &mut inspector,
                &target,
                &mut HistorySink::new(&mut history, &mut ReflectedSink::new(&mut targets)),
            )
            .unwrap();
        if !matches!(phase, PointerPhase::Up(_)) {
            assert_eq!(history.undo_len(), 0);
            assert_eq!(targets.0[0].0, HDR);
        }
    }
    assert_eq!(history.undo_len(), 1);
    assert_eq!(targets.0.each_ref().map(|t| t.0), [skin.color(); 2]);
}

#[test]
fn oklch_one_click_srgb_mapping_is_idempotent() {
    let mut skin = wide_skin();
    let point = skin.point(skin.node("sheet"), 0.99, 0.4);
    skin.pointer(PointerPhase::Down(PointerButton::Primary), point);
    skin.pointer(PointerPhase::Up(PointerButton::Primary), point);
    skin.events();
    assert!(!skin.picker.picker().wide_view().in_gamut(Gamut::Srgb));
    skin.click("raw");
    assert!(skin.picker.picker().wide_view().in_gamut(Gamut::Srgb));
    assert_eq!(skin.events().len(), 1);
    skin.click("raw");
    assert!(skin.events().is_empty());
}

#[test]
fn p3_extended_readback_survives_accept_and_reopen() {
    let mut skin = wide_skin();
    let point = skin.point(skin.node("sheet"), 0.99, 0.48);
    skin.pointer(PointerPhase::Down(PointerButton::Primary), point);
    skin.pointer(PointerPhase::Up(PointerButton::Primary), point);
    let raw = skin.color();
    assert!(raw.to_array().iter().any(|v| *v < 0.));
    let tx = skin
        .events()
        .into_iter()
        .find_map(|e| match e {
            ColorPickerEvent::Edit(edit) if edit.phase() == EditPhase::Commit => Some(edit.tx()),
            _ => None,
        })
        .unwrap();
    assert!(
        skin.picker
            .accept_edit(&mut skin.tree, &mut skin.store, tx, raw)
            .unwrap()
    );
    assert!(ColorPicker::new(raw).is_err());
    let mut reopened = ColorPicker::new_oklch(raw).unwrap();
    assert_eq!(reopened.linear(), raw);
    reopened.map_gamut(Gamut::DisplayP3).unwrap();
    assert!(reopened.wide_view().in_gamut(Gamut::DisplayP3));
    assert_eq!(reopened.linear().a, HDR.a);
}

#[test]
fn srgb_cube_corners_and_boundary_map_exactly_once() {
    for bits in 0..8 {
        let [r, g, b] = [1, 2, 4].map(|mask| f32::from(bits & mask != 0));
        let raw = Color::from_linear(r, g, b, 0.75);
        let mut picker = ColorPicker::new_oklch(raw).unwrap();
        for gamut in [Gamut::Srgb, Gamut::DisplayP3] {
            assert!(picker.wide_view().in_gamut(gamut), "{bits} {gamut:?}");
            picker.map_gamut(gamut).unwrap();
            assert_eq!(picker.linear(), raw);
        }
    }
    let mut near = ColorPicker::new_oklch(Color::from_linear(-0.00001, 0.9, 0.1, 1.)).unwrap();
    assert!(!near.wide_view().in_gamut(Gamut::Srgb));
    near.map_gamut(Gamut::Srgb).unwrap();
    let mapped = near.linear();
    near.map_gamut(Gamut::Srgb).unwrap();
    assert_eq!(near.linear(), mapped);
}

#[test]
fn signed_srgb_roundtrips_across_legacy_planes_and_p3_primaries() {
    let mut picker = ColorPicker::new_oklch(HDR).unwrap();
    picker.set_readout(ColorReadout::Srgb);
    for plane in [ColorPlane::Sv, ColorPlane::Okhsl] {
        picker.set_plane(plane);
        for raw in [-0.1, -0.00313081, -0.00313079, -0.0001, 0., 0.02, 2.] {
            let color = Color::from_linear(raw, 0.25, 0.3, 0.7);
            picker.replace_color(color).unwrap();
            let encoded = picker.number(ColorNumber::Red);
            if raw == -0.1 {
                close_to(encoded, -0.3491902, 0.000001);
            }
            picker.set_number(ColorNumber::Red, 0.).unwrap();
            picker.set_number(ColorNumber::Red, encoded).unwrap();
            close_to(picker.linear().r.into(), raw.into(), 1e-6);
        }
    }
    for primary in [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]] {
        let [r, g, b] =
            fret_render::color::convert_linear_rgb(Gamut::DisplayP3, Gamut::Srgb, primary)
                .map(|v| v as f32);
        picker
            .replace_color(Color::from_linear(r, g, b, 1.))
            .unwrap();
        for (field, value) in [ColorNumber::Red, ColorNumber::Green, ColorNumber::Blue]
            .into_iter()
            .zip(picker.rgb_readout())
        {
            picker.set_number(field, value).unwrap();
        }
        assert_eq!(picker.linear(), Color::from_linear(r, g, b, 1.));
    }
}

#[test]
fn signed_exposure_beyond_24_stops_and_per_target_mapping_are_undoable() {
    for count in 1..=2 {
        let first = Color::from_linear(-0.125, 0.5, 0.1, 0.6);
        let second = Color::from_linear(1.5, -0.1, 0.5, 0.25);
        let baseline = [first, second];
        let mut targets = Tints(baseline.map(Tint::new));
        let mut skin = wide_skin();
        skin.picker
            .replace_color(&mut skin.tree, &mut skin.store, first)
            .unwrap();
        skin.flush();
        let mut inspector = InspectorController::default();
        inspector.set_selection(DOCUMENT, [TargetId(0), TargetId(1)].into_iter().take(count));
        inspector.refresh(&targets);
        let target = inspector
            .capture_color_target("tint", &skin.tree, &skin.mount, skin.picker.parts().root())
            .unwrap();
        let mut history = EditHistory::<DocumentEdit>::default();
        for map in [false, true] {
            let mut expected = baseline;
            for color in &mut expected[..count] {
                let mut picker = ColorPicker::new_oklch(*color).unwrap();
                if map {
                    picker.map_gamut(Gamut::Srgb).unwrap();
                } else {
                    picker
                        .set_number(ColorNumber::Exposure, picker.exposure().ev() + 26.)
                        .unwrap();
                }
                *color = picker.linear();
            }
            let edit = ColorEdit::new(
                TransactionId::allocate(),
                EditPhase::Commit,
                if map {
                    ColorEditKind::MapGamut(Gamut::Srgb)
                } else {
                    ColorEditKind::Exposure {
                        session: false,
                        stops: 26.,
                    }
                },
                first,
                expected[0],
            );
            inspector
                .route_color_edit(
                    &target,
                    &skin.tree,
                    &skin.mount,
                    edit,
                    &mut HistorySink::new(&mut history, &mut ReflectedSink::new(&mut targets)),
                )
                .unwrap()
                .unwrap();
            assert_eq!(history.undo_len(), 1);
            assert_eq!(targets.0.each_ref().map(|t| t.0), expected);
            assert!(
                history
                    .try_undo(|edits| ReflectedSink::new(&mut targets)
                        .apply(edits[0].reversed())
                        .map(drop))
                    .unwrap()
            );
            assert_eq!(targets.0.each_ref().map(|t| t.0), baseline);
            assert!(
                history
                    .try_redo(|edits| ReflectedSink::new(&mut targets)
                        .apply(edits[0].clone())
                        .map(drop))
                    .unwrap()
            );
            assert_eq!(
                ColorPicker::new_oklch(targets.0[0].0).unwrap().linear(),
                expected[0]
            );
            assert!(
                history
                    .try_undo(|edits| ReflectedSink::new(&mut targets)
                        .apply(edits[0].reversed())
                        .map(drop))
                    .unwrap()
            );
            inspector.refresh(&targets);
        }
    }
}

#[test]
fn oklch_chroma_set_value_and_fixed_hue_are_stable() {
    let mut skin = wide_skin();
    let plane = skin.node("sheet");
    let axis = skin
        .tree
        .children(plane)
        .iter()
        .copied()
        .find(|&n| {
            skin.tree
                .semantic_node(n)
                .is_some_and(|s| s.label.as_deref() == Some("Chroma"))
        })
        .unwrap();
    let numeric = skin.tree.semantic_node(axis).unwrap().numeric.unwrap();
    assert_eq!((numeric.min(), numeric.max()), (0., 0.4));
    let request = SemanticActionRequest::new(&skin.tree, axis, A::SET_VALUE, Some(0.16));
    let hue = skin.picker.picker().wide_view().oklch().h;
    assert!(
        skin.picker
            .dispatch_semantic(&mut skin.tree, &mut skin.store, skin.mount.root(), request)
            .unwrap()
    );
    close_to(skin.picker.picker().wide_view().oklch().c, 0.16, 1e-6);
    assert_eq!(skin.picker.picker().wide_view().oklch().h, hue);
}

#[test]
fn studio_hue_preview_is_live_and_cancellation_restores_the_editors() {
    let studio = SKIN
        .replace("ink_console", "color_picker")
        .replace("base_rgba", "linear_rgba");
    for cancel in [
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
            repeat: false,
        },
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        InputEvent::WindowFocus(false),
    ] {
        let mut skin = Skin::with_tags(&studio, &[ColorPickerParts::STUDIO_TAG]);
        let node = skin.node("spectrum");
        let original = skin.color();
        let fields = ["hex", "hue", "linear_rgba", "plane_color", "editors"];
        let before = fields.map(|key| skin.value(key).clone());
        let ports = ["hex_text", "stops", "red_text", "alpha_text"]
            .map(|key| skin.mount.state_path(None, key).unwrap());
        let text = ports.map(|path| skin.store.public_value(path).unwrap().clone());
        skin.pointer(
            PointerPhase::Down(PointerButton::Primary),
            skin.point(node, 0.2, 0.5),
        );
        let down = skin.value("hue").clone();
        skin.pointer(PointerPhase::Move([10., 0.]), skin.point(node, 0.7, 0.5));
        assert_ne!(skin.value("hue"), &down);
        assert_eq!(
            skin.value("hue"),
            &UiValue::from(skin.picker.picker().coordinates()[0])
        );
        assert_ne!(skin.color(), original);
        assert_eq!(skin.value("editors"), &before[4]);
        skin.send(cancel);
        assert!(!skin.picker.is_previewing());
        assert_eq!(skin.color(), original);
        assert_eq!(fields.map(|key| skin.value(key).clone()), before);
        assert_eq!(
            ports.map(|path| skin.store.public_value(path).unwrap().clone()),
            text
        );
        assert!(skin.tree.pointer_capture(PointerId::Mouse).is_none());
    }
}

#[test]
fn mounted_continuous_drag_defers_editors_and_allocates_nothing() {
    let studio = SKIN
        .replace("ink_console", "color_picker")
        .replace("base_rgba", "linear_rgba");
    for wide in [false, true] {
        for key in ["sheet", "spectrum", "opacity", "light_power"] {
            let mut skin = if wide {
                projected_skin()
            } else {
                Skin::with_tags(&studio, &[ColorPickerParts::STUDIO_TAG])
            };
            let surface = skin.mount.root();
            let node = skin.node(key);
            let start = skin.point(node, 0.2, 0.45);
            skin.pointer(PointerPhase::Down(PointerButton::Primary), start);
            let editors = ["hex_text", "stops", "red_text", "alpha_text"]
                .map(|name| skin.mount.state_path(None, name).unwrap());
            let revisions = editors.map(|path| skin.store.revision(path).unwrap());
            let hex = skin.value("hex").clone();
            let mut bytes = 0;
            for n in 0..20 {
                let point = skin.point(node, n as f32 / 19.0, 0.45);
                let event = PointerPhase::Move([4., 0.]).at(PointerId::Mouse, point);
                let mut response = skin
                    .tree
                    .dispatch(surface, event.clone(), Default::default());
                let alloc = allocation_counter::measure(|| {
                    skin.picker
                        .handle_input(
                            &mut skin.tree,
                            &mut skin.store,
                            surface,
                            &event,
                            &mut response,
                        )
                        .unwrap();
                });
                assert_eq!(skin.value("hex"), &hex);
                assert_eq!(
                    editors.map(|path| skin.store.revision(path).unwrap()),
                    revisions,
                    "{key}/{n}"
                );
                assert!(
                    skin.picker.drain_events().any(
                        |e| matches!(e, ColorPickerEvent::Edit(e) if e.phase()==EditPhase::Live)
                    )
                );
                if n >= 4 {
                    bytes += alloc.bytes_total;
                }
            }
            let end = skin.point(node, 1.0, 0.45);
            skin.pointer(PointerPhase::Up(PointerButton::Primary), end);
            assert_eq!(
                skin.value("hex").as_str(),
                Some(skin.picker.picker().hex_preview().as_str())
            );
            assert_eq!(skin.store.public_value(editors[0]), Some(skin.value("hex")));
            assert_eq!(bytes, 0, "{key}");
        }
    }
}

#[test]
fn session_switches_capability_before_import_and_retains_negative_ev() {
    let tags = [ColorPickerParts::STUDIO_TAG];
    let source = r#"@fret(1)
        struct View { alpha: Number = 1.0 }
        export component Pair() {
            state legacy_view: View = {}
            state view: View = {}
            state projection: View = {}
            col {
                color_picker &legacy(picker_view: legacy_view) {
                    frame as part plane
                    frame as part hue_track
                    frame as part alpha_track
                }
                color_picker &wide(picker_view: view, wide_view: projection) {
                    frame as part plane
                    frame as part hue_track
                    frame as part alpha_track
                    frame &ev(w: 120px, h: 24px) as part exposure_track
                }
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
    let mut session = ColorPickerSession::default();
    let open = store.path("open");
    let value = store.path("value");
    let _ = store.set(open, true.into());
    let popover = |name| {
        let root = mount.named_node(name).unwrap();
        ColorPickerPopover::new(root, root, root, open)
    };
    let raw = Color::from_linear(-0.1, 0.5, 0.25, 0.8);
    for (name, color) in [("legacy", HDR), ("wide", raw)] {
        let _ = store.set(value, color.into());
        session
            .open_value(&mut tree, &mut store, &mount, popover(name), value, color)
            .unwrap();
        assert_eq!(session.controller().unwrap().picker().linear(), color);
    }
    assert!(session.controller().unwrap().picker().is_oklch());
    let request = SemanticActionRequest::new(
        &tree,
        mount.named_node("ev").unwrap(),
        A::SET_VALUE,
        Some(-2.),
    );
    assert!(
        session
            .dispatch_semantic(&mut tree, &mut store, mount.root(), request)
            .unwrap()
    );
    session.apply_value_edits(&mut tree, &mut store).unwrap();
    let edited = session.controller().unwrap().picker().linear();
    session.retire_value(&mut tree, &mut store).unwrap();
    session
        .open_value(
            &mut tree,
            &mut store,
            &mount,
            popover("wide"),
            value,
            edited,
        )
        .unwrap();
    let reopened = session.controller().unwrap().picker();
    assert_eq!(reopened.linear(), edited);
    assert_eq!(reopened.exposure().ev(), -2.);
}

fn projected_skin() -> Skin {
    let source = SKIN
        .replace(
            "state sample_view:",
            "state wide: PickerView = {}\n    state sample_view:",
        )
        .replace(
            "picker_view: sample_view,",
            "picker_view: sample_view, wide_view: wide,",
        );
    let mut skin = Skin::with_source(&source);
    let picker = ColorPicker::new_oklch(HDR).unwrap();
    skin.picker = ColorPickerController::attach(
        &mut skin.tree,
        &mut skin.store,
        &skin.mount,
        skin.picker.parts().root(),
        picker,
    )
    .unwrap();
    skin.flush();
    skin
}

#[test]
fn live_direction_change_republishes_oklch_geometry() {
    let mut skin = projected_skin();
    let path = skin
        .mount
        .state_path(Some(skin.node("workbench")), "wide")
        .unwrap();
    for (locale, direction) in [
        ("ar", fret_core::Direction::Rtl),
        ("en", fret_core::Direction::Ltr),
    ] {
        skin.store.set_system_locale(Some(locale), direction);
        skin.flush();
        let expected = skin.picker.picker().studio_wide_view(direction.is_rtl());
        let actual = skin.store.public_value(path).unwrap().as_object().unwrap();
        for field in ["rtl", "x", "srgb_x", "p3_x", "rows"] {
            assert_eq!(
                actual.get(field),
                expected.as_object().unwrap().get(field),
                "{field}"
            );
        }
    }
}
