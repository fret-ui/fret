use fret_base::UiSession;
use fret_core::{
    PointerButton, PointerId, input::PointerPhase, layout::ViewportMetrics, text::TextLayoutCache,
};
use fret_data::{
    frame::SurfaceFrameInput,
    parse_blueprint,
    runtime::{BundleError, BundleMountOptions, FretBundle},
};

const PANEL: &str = r##"@fret(1)
export component Panel() {
    toggle &sound {
        row(w: 80dp, h: 32dp, bg: #17314d) @wire(headless::Toggle::Trigger) as export part trigger {
            text("Sound", selectable: false)
        }
    }
}
"##;

#[test]
fn warmed_bundle_frames_allocate_nothing() {
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    let mut ui = UiSession::with_text(text);
    let bundle = FretBundle::compile_single_module(PANEL).unwrap();
    let mut mount = ui
        .mount_bundle(&bundle, "Panel", Default::default())
        .unwrap();
    assert!(
        ui.controls()
            .control(mount.named_node("sound").unwrap())
            .is_some()
    );

    let mut input = SurfaceFrameInput::new(
        mount.root(),
        ViewportMetrics::new([160.0, 80.0]),
        1.0,
        0.016,
    );
    input.force_extract = true;
    for _ in 0..8 {
        assert!(ui.step_bundle(&mut mount, input).unwrap().repainted());
    }
    assert!(!ui.draw_list().commands().is_empty());

    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            assert!(ui.step_bundle(&mut mount, input).unwrap().repainted());
        }
    });
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

#[test]
fn blueprint_mount_attaches_controls_and_routes_input() {
    let mut ui = UiSession::default();
    let mut mount = ui
        .mount_blueprint(parse_blueprint(PANEL).unwrap(), "Panel", Default::default())
        .unwrap();
    let sound = mount.named_node("sound").unwrap();
    assert!(ui.controls().control(sound).is_some());

    let input = SurfaceFrameInput::new(mount.root(), ViewportMetrics::new([160.0, 80.0]), 1.0, 0.0);
    assert!(ui.step_bundle(&mut mount, input).unwrap().repainted());
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, [8.0, 8.0]);
    let up = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [8.0, 8.0]);
    ui.dispatch(mount.root(), down, Default::default());
    assert!(ui.dispatch(mount.root(), up, Default::default()).consumed);
}

#[test]
fn steps_bundle_mounts_together_under_one_presenting_root() {
    let mut ui = UiSession::new();
    let alpha = ui.store_mut().path("alpha");
    assert!(ui.store_mut().set(alpha, 1.0.into()));
    let app = FretBundle::compile_single_module(
        r##"@fret(1)
extern readonly alpha: Number
export component Parent() { col(w: .fill, h: .fill) }
export component Child() { frame &card(w: 40dp, h: 20dp, bg: #17314d, opacity: alpha) }
"##,
    )
    .unwrap();
    let paths = [alpha];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut parent = ui.mount_bundle(&app, "Parent", options).unwrap();
    let mut child = ui
        .mount_bundle(
            &app,
            "Child",
            options.with(|options| options.parent = Some(parent.root())),
        )
        .unwrap();
    let card = child.named_node("card").unwrap();
    assert!(ui.store_mut().set(alpha, 0.5.into()));

    let input =
        SurfaceFrameInput::new(parent.root(), ViewportMetrics::new([160.0, 80.0]), 1.0, 0.0);
    assert!(
        ui.step_bundles([&mut parent, &mut child], input)
            .unwrap()
            .repainted()
    );
    assert_eq!(ui.tree().style(card).unwrap().opacity, 0.5);
    assert!(!ui.draw_list().commands().is_empty());
}

#[test]
fn rejected_control_attachment_removes_the_new_bundle() {
    let mut ui = UiSession::new();
    let bundle = FretBundle::compile_single_module(PANEL).unwrap();
    let _mount = ui
        .mount_bundle(&bundle, "Panel", Default::default())
        .unwrap();
    *ui.tree_mut() = Default::default();

    assert!(matches!(
        ui.mount_bundle(&bundle, "Panel", Default::default()),
        Err(BundleError::Mount { code: "E609", .. })
    ));
    assert!(ui.tree().is_empty());
}

#[test]
fn unmount_bundle_retires_only_its_own_tree_and_controls() {
    let mut ui = UiSession::new();
    let bundle = FretBundle::compile_single_module(PANEL).unwrap();
    let mount = ui
        .mount_bundle(&bundle, "Panel", Default::default())
        .unwrap();
    let peer = ui
        .mount_bundle(&bundle, "Panel", Default::default())
        .unwrap();
    let removed = mount.named_node("sound").unwrap();
    let retained = peer.named_node("sound").unwrap();
    assert!(ui.controls().control(removed).is_some());
    assert!(ui.controls().control(retained).is_some());

    let root = mount.root();
    ui.unmount_bundle(mount).unwrap();

    assert!(ui.tree().kind(root).is_none());
    assert!(ui.controls().control(removed).is_none());
    assert!(ui.tree().kind(peer.root()).is_some());
    assert!(ui.controls().control(retained).is_some());
}

#[test]
fn unmount_bundle_returns_handle_intact_on_wrong_session_error() {
    let mut owner = UiSession::new();
    let mut other = UiSession::new();
    let bundle = FretBundle::compile_single_module(PANEL).unwrap();
    let mount = owner
        .mount_bundle(&bundle, "Panel", Default::default())
        .unwrap();
    let root = mount.root();
    let sound = mount.named_node("sound").unwrap();

    let err = other.unmount_bundle(mount).unwrap_err();
    assert!(matches!(
        err.error(),
        BundleError::Mount { code: "E609", .. }
    ));
    assert!(owner.tree().kind(root).is_some());
    assert!(owner.controls().control(sound).is_some());

    let (_, recovered) = err.into_parts();
    owner.unmount_bundle(recovered).unwrap();
    assert!(owner.tree().kind(root).is_none());
    assert!(owner.controls().control(sound).is_none());
}

#[test]
fn publish_bundle_settles_authored_state_and_returns_actions() {
    let source = r##"@fret(1)
action clicked() = "demo.clicked"
component Trigger() wraps headless::Button {
    event activate()
    row(w: 80dp, h: 32dp, a11y_label: "Run") {
        on press => emit self::activate()
    }
}
export component Main() {
    state count: Int = 0
    col(w: 100%, h: 100%) {
        Trigger &run() {
            on activate => {
                set count = count + 1
                emit clicked()
            }
        }
        text(f"{count}", key: "count")
    }
}
"##;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut ui = UiSession::new();
    let mut mount = ui
        .mount_bundle(
            &bundle,
            "Main",
            BundleMountOptions::default().with_actions(&["demo.clicked"]),
        )
        .unwrap();
    let input = SurfaceFrameInput::new(
        mount.root(),
        ViewportMetrics::new([160.0, 80.0]),
        1.0,
        0.016,
    );
    ui.step_bundle(&mut mount, input).unwrap();

    let run = mount.named_node("run").unwrap();
    let rect = ui.tree().bounds(run).unwrap();
    let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    ui.dispatch(
        mount.root(),
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center),
        Default::default(),
    );
    ui.dispatch(
        mount.root(),
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, center),
        Default::default(),
    );
    let batch = ui.publish_bundle(&mut mount).unwrap();
    assert_eq!(batch.actions().len(), 1);
    ui.step_bundle(&mut mount, input).unwrap();

    let readout = ui.tree().find_by_key(mount.root(), "count").unwrap();
    assert_eq!(ui.tree().text_content(readout).unwrap().as_str(), "1");
    ui.unmount_bundle(mount).unwrap();
}

#[test]
fn step_bundle_reports_idle_partial_and_resize_damage() {
    let source = r##"@fret(1)
extern readonly active: Bool
export component Hud() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #09090B) {
        frame &indicator(
            w: 28dp,
            h: 18dp,
            bg: active ? #10B981 : #3F3F46,
        )
    }
}
"##;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut ui = UiSession::new();
    let active = ui.store_mut().path("active");
    assert!(ui.store_mut().set(active, false.into()));
    let paths = [active];
    let mut mount = ui
        .mount_bundle(
            &bundle,
            "Hud",
            BundleMountOptions::default().with_extern_paths(&paths),
        )
        .unwrap();

    // First frame produces full damage.
    let input = SurfaceFrameInput::new(
        mount.root(),
        ViewportMetrics::new([240.0, 120.0]),
        1.0,
        0.016,
    );
    let first = ui.step_bundle(&mut mount, input).unwrap();
    assert!(first.repainted());
    assert!(first.damage().is_full());
    assert_eq!(ui.damage(), first.damage());

    // Idle frame reuses draw list and reports empty damage.
    let idle = ui.step_bundle(&mut mount, input).unwrap();
    assert!(!idle.repainted());
    assert!(idle.damage().is_empty());
    assert!(ui.damage().is_empty());

    // Mutating a single indicator produces exact partial damage for that node.
    assert!(ui.store_mut().set(active, true.into()));
    let mutated = ui.step_bundle(&mut mount, input).unwrap();
    assert!(mutated.repainted());
    assert!(!mutated.damage().is_empty());
    assert!(!mutated.damage().is_full());
    assert_eq!(ui.damage(), mutated.damage());
    let indicator = mount.named_node("indicator").unwrap();
    let indicator_bounds = ui.tree().bounds(indicator).unwrap();
    let rects: Vec<_> = mutated.damage().iter().collect();
    assert_eq!(rects, vec![indicator_bounds]);
    assert!(mutated.damage().area() < 240.0 * 120.0);

    // Subsequent idle frame is empty again.
    let idle_after = ui.step_bundle(&mut mount, input).unwrap();
    assert!(!idle_after.repainted());
    assert!(idle_after.damage().is_empty());

    // Resizing the viewport produces full damage.
    let resized_input = SurfaceFrameInput::new(
        mount.root(),
        ViewportMetrics::new([320.0, 180.0]),
        1.0,
        0.016,
    );
    let resized = ui.step_bundle(&mut mount, resized_input).unwrap();
    assert!(resized.damage().is_full());
    assert!(ui.damage().is_full());

    // Idle frame at the resized viewport returns to empty damage.
    let idle_resized = ui.step_bundle(&mut mount, resized_input).unwrap();
    assert!(!idle_resized.repainted());
    assert!(idle_resized.damage().is_empty());

    ui.unmount_bundle(mount).unwrap();
}

#[test]
fn step_bundle_reextracts_draw_list_when_switching_roots_a_b_a() {
    let source = r##"@fret(1)
export component PanelA() {
    frame(w: 100%, h: 100%, bg: #EF4444)
}
export component PanelB() {
    row(w: 100%, h: 100%, bg: #3B82F6) {
        frame(w: 24dp, h: 24dp, bg: #FFFFFF)
    }
}
"##;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut ui = UiSession::new();
    let mut mount_a = ui
        .mount_bundle(&bundle, "PanelA", Default::default())
        .unwrap();
    let mut mount_b = ui
        .mount_bundle(&bundle, "PanelB", Default::default())
        .unwrap();

    let viewport = ViewportMetrics::new([160.0, 90.0]);
    let input_a = SurfaceFrameInput::new(mount_a.root(), viewport, 1.0, 0.016);
    let input_b = SurfaceFrameInput::new(mount_b.root(), viewport, 1.0, 0.016);

    let first_a = ui.step_bundle(&mut mount_a, input_a).unwrap();
    assert!(first_a.repainted());
    assert!(first_a.damage().is_full());
    let commands_a = ui.draw_list().commands().to_vec();

    let first_b = ui.step_bundle(&mut mount_b, input_b).unwrap();
    assert!(first_b.repainted());
    assert!(first_b.damage().is_full());
    let commands_b = ui.draw_list().commands().to_vec();
    assert_ne!(commands_a, commands_b);

    // Switching back to clean mount_a must re-extract mount_a instead of leaving mount_b's draw list.
    let second_a = ui.step_bundle(&mut mount_a, input_a).unwrap();
    assert!(second_a.repainted());
    assert!(second_a.damage().is_full());
    assert_eq!(ui.draw_list().commands(), commands_a.as_slice());

    // Now staying on mount_a is genuinely idle.
    let idle_a = ui.step_bundle(&mut mount_a, input_a).unwrap();
    assert!(!idle_a.repainted());
    assert!(idle_a.damage().is_empty());

    // Stepping mount_b directly through runtime() must not leave stale commands when returning to step_bundle(mount_a).
    let runtime_b = ui.runtime().step(input_b, [&mut mount_b]).unwrap();
    assert!(runtime_b.repainted());
    assert!(runtime_b.damage().is_full());
    assert_eq!(ui.draw_list().commands(), commands_b.as_slice());

    let third_a = ui.step_bundle(&mut mount_a, input_a).unwrap();
    assert!(third_a.repainted());
    assert!(third_a.damage().is_full());
    assert_eq!(ui.draw_list().commands(), commands_a.as_slice());

    ui.unmount_bundle(mount_a).unwrap();
    ui.unmount_bundle(mount_b).unwrap();
}

#[test]
fn set_damage_tracking_toggles_incremental_damage_reporting() {
    let source = r##"@fret(1)
extern readonly lit: Bool
export component Lamp() {
    col(w: 100%, h: 100%, bg: #09090B) {
        frame(w: 20dp, h: 20dp, bg: lit ? #10B981 : #3F3F46)
    }
}
"##;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut ui = UiSession::new();
    assert!(ui.is_damage_tracking_enabled());
    let lit = ui.store_mut().path("lit");
    assert!(ui.store_mut().set(lit, false.into()));
    let paths = [lit];
    let mut mount = ui
        .mount_bundle(
            &bundle,
            "Lamp",
            BundleMountOptions::default().with_extern_paths(&paths),
        )
        .unwrap();
    let input = SurfaceFrameInput::new(
        mount.root(),
        ViewportMetrics::new([120.0, 60.0]),
        1.0,
        0.016,
    );
    ui.step_bundle(&mut mount, input).unwrap();

    ui.set_damage_tracking(false);
    assert!(!ui.is_damage_tracking_enabled());
    assert!(ui.store_mut().set(lit, true.into()));
    let full = ui.step_bundle(&mut mount, input).unwrap();
    assert!(full.repainted());
    assert!(full.damage().is_full());

    let idle = ui.step_bundle(&mut mount, input).unwrap();
    assert!(!idle.repainted());
    assert!(idle.damage().is_empty());

    ui.set_damage_tracking(true);
    assert!(ui.is_damage_tracking_enabled());
    assert!(ui.store_mut().set(lit, false.into()));
    let baseline = ui.step_bundle(&mut mount, input).unwrap();
    assert!(baseline.damage().is_full());
    assert!(ui.store_mut().set(lit, true.into()));
    let partial = ui.step_bundle(&mut mount, input).unwrap();
    assert!(!partial.damage().is_empty());
    assert!(!partial.damage().is_full());

    ui.unmount_bundle(mount).unwrap();
}
