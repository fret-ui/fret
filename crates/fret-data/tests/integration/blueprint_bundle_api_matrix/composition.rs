use super::*;
use fret_data::{
    BlueprintDraft, GpuSurfaceBounds, MountId, SandboxPolicy,
    patch::{DecoratorAttachment, GpuAdmissionBudget},
    schema::{DescriptorCatalog, PartRole, TagSpec},
};
use fret_loader::EntryPortKind;
use fret_render::Color;

#[test]
fn repeated_slot_fills_isolate_local_outputs_and_keep_live_caller_outputs() {
    let source = r#"@fret(1)
extern readonly rows: List<Int>
extern readonly title: String
component Caller(value: String) {
    out label: String = value
    frame
}
component Child() {
    state sample: String = "local"
    out label: String = sample
    frame
}
component Repeat(items: List<Int>) {
    col { for id in items key id { col { SLOT } } }
}
export component Main() {
    col {
        Caller &caller_handle(value: title)
        Repeat &repeated(items: rows) { FILL_START
            Child &c()
            text(&c.label)
            text(&caller_handle.label)
        FILL_END }
    }
}
"#;
    for (slot, open, close) in [("slot item", "fill item {", "}"), ("slot", "", "")] {
        let source = source
            .replace("SLOT", slot)
            .replace("FILL_START", open)
            .replace("FILL_END", close);
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let (rows, title) = (store.path("rows"), store.path("title"));
        let list = |ids: &[i64]| UiValue::List(ids.iter().copied().map(UiValue::I64).collect());
        assert!(store.set(rows, list(&[1, 2])));
        assert!(store.set(title, "before".into()));
        let mut view = mount(&mut tree, &mut store, &source, &[]);
        let repeated = view.named_node("repeated").unwrap();
        let &[first, second] = tree.children(repeated) else {
            panic!("expected two projected rows")
        };
        let children =
            [first, second].map(|row| <[NodeId; 3]>::try_from(tree.children(row)).unwrap());
        let assert_text =
            |tree: &UiTree, children: &[[NodeId; 3]], expected_local: &[&str], expected_outer| {
                assert_eq!(children.len(), expected_local.len());
                for (index, &[_, local, outer]) in children.iter().enumerate() {
                    assert_eq!(
                        tree.text_content(local).unwrap().as_str(),
                        expected_local[index]
                    );
                    assert_eq!(tree.text_content(outer).unwrap().as_str(), expected_outer);
                }
            };
        assert_text(&tree, &children, &["local", "local"], "before");
        let changed = view.state_path(Some(children[0][0]), "sample").unwrap();
        assert_ne!(
            view.state_path(Some(children[1][0]), "sample"),
            Some(changed)
        );
        assert!(store.set(changed, "edited".into()));
        assert!(store.set(title, "after".into()));
        view.flush(&mut tree, &mut store).unwrap();
        assert_text(&tree, &children, &["edited", "local"], "after");

        assert!(store.set(rows, list(&[2, 1])));
        view.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(repeated), [second, first]);
        for (row, children) in [first, second].into_iter().zip(children) {
            assert_eq!(tree.children(row), children);
        }
        assert_text(&tree, &children, &["edited", "local"], "after");

        let survivor = view.state_path(Some(children[1][0]), "sample").unwrap();
        assert!(store.set(survivor, "survives".into()));
        assert!(store.set(rows, list(&[2])));
        view.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(repeated), [second]);
        assert!(tree.kind(first).is_none());
        assert_text(&tree, &children[1..], &["survives"], "after");

        assert!(store.set(rows, list(&[2, 1])));
        view.flush(&mut tree, &mut store).unwrap();
        let &[retained, inserted] = tree.children(repeated) else {
            panic!("expected the reinserted row")
        };
        assert_eq!(retained, second);
        assert_ne!(inserted, first);
        let replacement = <[NodeId; 3]>::try_from(tree.children(inserted)).unwrap();
        let live = [children[1], replacement];
        assert_text(&tree, &live, &["survives", "local"], "after");
        let inserted_path = view.state_path(Some(replacement[0]), "sample").unwrap();
        assert_ne!(inserted_path, survivor);

        let next = source
            .strip_suffix("    }\n}\n")
            .unwrap()
            .replace("text(&c.label)", "text(&c.label, opacity: 0.75)")
            + "        frame &reload_marker\n    }\n}\n";
        patch_blueprint(
            &mut tree,
            &mut store,
            &mut view,
            parse_blueprint(&next).unwrap(),
        )
        .unwrap();
        assert!(view.named_node("reload_marker").is_some());
        assert_eq!(view.named_node("repeated"), Some(repeated));
        assert_eq!(tree.children(repeated), [retained, inserted]);
        for (row, children) in [retained, inserted].into_iter().zip(live) {
            assert_eq!(tree.children(row), children);
            assert_eq!(tree.style(children[1]).unwrap().opacity, 0.75);
        }
        assert_eq!(view.state_path(Some(live[0][0]), "sample"), Some(survivor));
        assert_eq!(
            view.state_path(Some(live[1][0]), "sample"),
            Some(inserted_path)
        );
        assert!(store.set(inserted_path, "inserted".into()));
        assert!(store.set(title, "reloaded".into()));
        view.flush(&mut tree, &mut store).unwrap();
        assert_text(&tree, &live, &["survives", "inserted"], "reloaded");
    }
}

#[test]
fn repeated_fill_allocation_growth_depends_on_its_referenced_outputs() {
    use std::fmt::Write;

    fn measure(outer_outputs: usize, row_count: i64) -> [u64; 2] {
        let mut source = String::from(
            r#"@fret(1)
extern readonly items: List<Int>
component Caller(value: String) {
    out label: String = value
"#,
        );
        for index in 0..outer_outputs {
            writeln!(source, "out extra_{index}: String = value").unwrap();
        }
        source.push_str(
            r#"    frame
}
component Repeat(items: List<Int>) { col { for item in items key item { col { slot } } } }
export component Main() {
    col {
        Caller &used(value: "projected")
        text &outside(f"outside"#,
        );
        for index in 0..outer_outputs {
            write!(source, " {{&used.extra_{index}}}").unwrap();
        }
        source.push_str("\")\nRepeat &repeated(items: items) { text(&used.label) }\n} }\n");
        let module = parse_blueprint(&source).unwrap().compile(&[]).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let items = store.path("items");
        let keys = |keys: Vec<i64>| UiValue::List(keys.into_iter().map(UiValue::I64).collect());
        assert!(store.set(items, keys((0..row_count).collect())));
        let mut mounted = None;
        let mount = allocation_counter::measure(|| {
            mounted = Some(
                module
                    .mount(&mut tree, &mut store, "Main", Default::default())
                    .unwrap(),
            );
        });
        let mut mounted = mounted.unwrap();
        let outside = mounted.named_node("outside").unwrap();
        assert_eq!(
            tree.text_content(outside).unwrap().as_str(),
            "outside".to_owned() + &" projected".repeat(outer_outputs)
        );
        let repeated = mounted.named_node("repeated").unwrap();
        let original = tree.children(repeated).to_vec();
        assert_eq!(original.len(), row_count as usize);
        assert!(store.set(items, keys((0..row_count).rev().collect())));
        let reorder = allocation_counter::measure(|| {
            mounted.flush(&mut tree, &mut store).unwrap();
        });
        assert!(tree.children(repeated).iter().eq(original.iter().rev()));
        for &row in &original {
            assert_eq!(
                tree.text_content(tree.children(row)[0]).unwrap().as_str(),
                "projected"
            );
        }
        [mount.bytes_total, reorder.bytes_total]
    }

    const SMALL: i64 = 4;
    const LARGE: i64 = 28;
    let [small, large] = [SMALL, LARGE].map(|rows| measure(0, rows));
    let [small_wide, large_wide] = [SMALL, LARGE].map(|rows| measure(48, rows));
    for (operation, index) in [("mount", 0), ("reorder", 1)] {
        let baseline = large[index] - small[index];
        let wide = large_wide[index] - small_wide[index];
        assert!(
            wide <= baseline + 768 * (LARGE - SMALL) as u64,
            "{operation} with one referenced output grew by {wide} bytes with extra outer outputs and {baseline} bytes without them"
        );
    }
}

#[test]
fn wrapped_self_parts_and_decorator_edges_use_the_live_bundle_topology() {
    const DECORATOR: TagSpec =
        TagSpec::new("audit_decorator", &[]).with_root_part(PartRole::Decorator, &["context"]);
    const TRIGGER: &[PartSpec] = &[PartSpec::required("trigger")];
    const LABEL: &[PartSpec] = &[PartSpec::required("label")];

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
component Check() wraps headless::Checkbox { row @wire(headless::Checkbox::Trigger) as export part trigger }
component Choice() wraps headless::RadioGroup { row { text &label("Choice") @wire(headless::RadioGroup::Item) as export part label } }
component Hint() { audit_decorator }
export component Main() {
    col {
        Check &check
        Choice()
        button &save
        Hint &hint @attach_to(&save, route: .context)
    }
}
"#,
        &[DECORATOR, TagSpec::new("checkbox", &[]).with_parts(TRIGGER)],
    );
    let check = view.named_node("check").unwrap();
    let save = view.named_node("save").unwrap();
    let hint = view.named_node("hint").unwrap();
    assert_eq!(view.wrapped_controller(check), Some("Checkbox"));
    assert_eq!(view.self_part(check), Some("trigger"));
    assert_eq!(view.part(check), None);
    assert_eq!(view.resolve_entry_template(check, "Main"), Some("Main"));
    assert_eq!(view.resolve_entry_template(check, "Unknown"), None);
    assert_eq!(
        view.decorator_attachments(),
        &[DecoratorAttachment {
            decorator: hint,
            primary: save,
            route: Some("context".into())
        }]
    );

    let catalog = |parts| {
        let mut catalog = DescriptorCatalog::default();
        catalog
            .register(
                TagSpec::new("radio_group", &[])
                    .with_parts(parts)
                    .try_descriptor("audit", 1, "radio_group")
                    .unwrap(),
            )
            .unwrap();
        catalog
    };
    assert!(view.validate_descriptor_parts(&catalog(LABEL)).is_ok());
    let error = view
        .validate_descriptor_parts(&catalog(TRIGGER))
        .unwrap_err();
    assert_eq!(error, "`radio_group` requires part `trigger`");
}

#[test]
fn host_theme_switch_preserves_lexical_override_and_projected_state() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount(
        &mut tree,
        &mut store,
        r##"@fret(1)
tokens Palette { ink: Color = #000000 }
theme pale for Palette { ink = #ffffff }
theme bright for Palette { ink = #ff0000 }
export component Main() {
    state caption: String = "Draft"
    col {
        text &label(caption, color: $Palette.ink)
        frame &accent(bg: $Palette.ink) @theme(apply: bright)
    }
}
"##,
        &[],
    );
    let label = view.named_node("label").unwrap();
    let accent = view.named_node("accent").unwrap();
    let token = ReadScopedPath::<UiValue>::token("$Palette.ink", None);
    assert_eq!(
        token.get(&store, &view),
        Some(&UiValue::Color(Color::BLACK))
    );
    view.set_themes(&mut tree, &mut store, ["pale".into()])
        .unwrap();
    assert_eq!(
        token.get_at(&store, &view, label),
        Some(&UiValue::Color(Color::WHITE))
    );
    assert_eq!(tree.style(label).unwrap().text_color, Color::WHITE);
    assert_eq!(
        tree.style(accent).unwrap().background,
        Color::from_hex("#ff0000").unwrap()
    );
    assert!(
        view.set_themes(&mut tree, &mut store, ["missing".into()])
            .is_err()
    );
    assert_eq!(tree.style(label).unwrap().text_color, Color::WHITE);
    view.set_themes(&mut tree, &mut store, []).unwrap();
    assert_eq!(tree.style(label).unwrap().text_color, Color::BLACK);
    assert_eq!(tree.text_content(label).unwrap().as_str(), "Draft");
}

#[test]
fn bundle_nodes_accept_a_host_domain_hit_through_the_typed_presentation() {
    use fret_core::{
        SeatId,
        behaviors::{
            OpenPresentation, PlacementTarget, PortalClip, PortalModal, PresentationSource,
        },
        layout::{LayoutPass, RootSizing, ViewportMetrics},
    };
    use fret_render::Rect;

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
export component Main() {
    stack &panel(w: 120px, h: 100px) {
        frame &canvas(w: 100px, h: 80px)
        frame &popup(w: 20px, h: 12px)
    }
}
"#,
        &[],
    );
    let surface = view.presenting_surface();
    let [panel, canvas, popup] =
        ["panel", "canvas", "popup"].map(|name| view.named_node(name).unwrap());
    let layout = || {
        LayoutPass::new(ViewportMetrics::new([180.0, 140.0])).for_root(surface, RootSizing::Surface)
    };
    tree.layout(layout());
    let host = tree
        .capture_portal_host(surface, panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let registration = tree
        .register_domain_hit(
            host,
            canvas,
            "record".into(),
            7,
            Rect::new(8.0, 9.0, 5.0, 6.0),
        )
        .unwrap();
    let hit = registration.hit();
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.opening_id(popup), None);

    let target = PlacementTarget::Point([30.0, 25.0]);
    let layer = Layer::new(popup, LayerKind::Persistent)
        .with(|layer| layer.placement_target = Some(target));
    let mut request = OpenPresentation::portal_panel(
        host,
        layer,
        tree.capture_presentation_seat(SeatId::PRIMARY),
    );
    request.source = PresentationSource::DomainHit(&hit);
    let opening = tree.open_presentation(request).unwrap();
    tree.layout(layout());
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(tree.layer_placement(popup).unwrap().target, target);
    assert_eq!(hit.target(), Some(("record".into(), 7)));
    assert!(view.owns_live_node(&tree, popup));
}

#[test]
fn entry_ports_confirmation_and_gpu_reservation_share_the_verified_mount() {
    let namespace = MountId("mod.verified".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.gpu_surface = Some(
        GpuSurfaceBounds::new([320, 240], 1.0, std::num::NonZeroU32::MIN)
            .expect("valid GPU surface bounds"),
    );
    policy.allow_action(
        "mod.verified.apply",
        fret_data::ActionPermission::default()
            .with(|options| options.confirmation = Some("Apply?".into())),
    );
    let source = parse_blueprint(
        r#"@fret(1)
action apply() = "apply"
export component Main(start: Int = 2) {
    state count: Int = 0
    out total: Int = start + count
    row(opacity: 0.5) {
        button &apply { on click => { set count = count + 1; emit apply() } }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = BlueprintDraft::new(source)
        .mount(
            &mut tree,
            &mut store,
            "Main",
            Some(namespace.clone()),
            &policy,
        )
        .unwrap();
    assert_eq!(view.namespace().unwrap(), &namespace);
    assert_eq!(
        view.sandbox_policy().unwrap().gpu_surface,
        policy.gpu_surface
    );
    assert_eq!(view.mount_profile().sandbox_policy(), view.sandbox_policy());
    assert!(view.module().unwrap().fretb_bytes().is_some());
    let start = view.entry_port("start", EntryPortKind::CompParam).unwrap();
    let total = view.entry_port("total", EntryPortKind::Out).unwrap();
    assert_eq!(view.entry_ports().len(), 2);
    assert!(view.entry_ports().contains(&start) && view.entry_ports().contains(&total));
    assert_eq!(view.entry_port("total", EntryPortKind::CompParam), None);
    assert_eq!(view.named_output("total"), Some(&2_i64.into()));
    assert!(matches!(
        view.gpu_admission_budget(),
        GpuAdmissionBudget {
            isolated_layers: 1,
            nesting_depth: 1,
            ..
        }
    ));
    let action = view.host_action("apply").unwrap();
    assert_eq!(view.action_confirmation(&store, action), Some("Apply?"));
    let target = view.named_node("apply").unwrap();
    assert!(tree.trigger(target, &EventKind::Click, ChangeSource::Programmatic));
    let frame = store.publish_frame(&mut tree, [&mut view]).unwrap();
    assert!(frame.actions().is_empty());
    assert_eq!(view.named_output("total"), Some(&2_i64.into()));
    let [confirmation] = frame.confirmations() else {
        panic!("expected one confirmation")
    };
    assert_eq!(confirmation.actions(), &[(action, "Apply?".into())]);
    assert!(store.approve_confirmation(&tree, confirmation.clone()));
    assert_eq!(
        store
            .publish_frame(&mut tree, [&mut view])
            .unwrap()
            .actions()
            .len(),
        1
    );
    assert_eq!(view.named_output("total"), Some(&3_i64.into()));
}
