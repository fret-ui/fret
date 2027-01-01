use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::{
    ChangeSource, ClockDomain, EventKind, NodeId, SeatId, UiAction, UiTree, WakeDemand,
    layout::ViewportMetrics, paint::PaintCache, text::TextLayoutCache,
};
use fret_data::{
    DataStore, PathId, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput, SurfaceFrameResult},
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_loader::MountProfile;
use fret_render::DrawList;

const SOURCE: &str = r#"@fret(1)
export enum Mode { First, Second, Third }
extern readonly mode: Mode = "mode"
extern readonly admitted: Bool = "admitted"
action outgoing_click() = "outgoing_click"
action started() = "started"
action finished() = "finished"
keyframes glow { from { x: 0px } to { x: 80px } }
keyframes outgoing { from { opacity: 1 } to { opacity: 0 } }
keyframes incoming { from { opacity: 0 } to { opacity: 1 } }
keyframes interruption { from { opacity: 1 } to { opacity: 0.25 } }
export component Main() {
    choreography flow(mode) {
        from .First -> .Second {
            handoff: .wait_exit
            &old { play outgoing duration: 200ms curve: .linear phase: .exit }
            &new { play incoming duration: 400ms curve: .linear }
            cue("motion/arrival") at 0ms
            cue("motion/late") at 350ms
        }
        from .Second -> .Third {
            &new { play interruption duration: 200ms curve: .linear }
            cue("motion/interruption") at 0ms
        }
    }
    row &surface(w: 240px, h: 50px) {
        if mode == .First {
            button &old(w: 100px, h: 40px) @animation(frames: glow, track: "glow", duration: 1s, curve: .linear, iterations: .infinite) {
                on press => emit outgoing_click()
            }
        }
        if mode != .First {
            button &new(w: 80px, h: 40px, opacity: 0.25)
            if admitted { frame &guard }
        }
        frame &steady(w: 30px, h: 40px)
            @animation(frames: glow, track: "glow", duration: 1s, curve: .linear, iterations: .infinite)
    }
}
"#;

fn package_files(source: &str) -> Vec<(String, Vec<u8>)> {
    let mut files = vec![
        ("fret.toml".into(), b"[package]\nname = 'motion_app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[assets]\ninclude = ['assets/motion/*.wav']\n".to_vec()),
        ("main.fret".into(), source.as_bytes().to_vec()),
    ];
    for (sample, name) in ["arrival", "late", "interruption", "unrelated"]
        .into_iter()
        .enumerate()
    {
        // Mono 16-bit PCM with one sample. Distinct samples give each cue its own asset ID.
        let mut wave = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0".to_vec();
        wave.extend((sample as i16).to_le_bytes());
        files.push((format!("assets/motion/{name}.wav"), wave));
    }
    files
}

fn package(source: &str) -> FretBundle {
    let mut fs = MemoryPackageFs::new();
    for (name, bytes) in package_files(source) {
        fs.insert_bytes(name, bytes);
    }
    let output = compile_package(&fs, "", None, &CompileOptions::default());
    let bytes = output
        .fretb
        .unwrap_or_else(|| panic!("{:#?}", output.diagnostics));
    FretBundle::from_fretb(&bytes, &MountProfile::default()).unwrap()
}

struct Harness {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    mode: PathId,
    admitted: PathId,
    text: TextLayoutCache,
    paint: PaintCache,
    draw: DrawList,
}

fn options(paths: &[PathId]) -> BundleMountOptions<'_> {
    BundleMountOptions::default()
        .with_extern_paths(paths)
        .with_actions(&["outgoing_click", "started", "finished"])
}

impl Harness {
    fn new(source: &str) -> Self {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        tree.set_cue_capacity(16);
        let mode = store.path("mode");
        let admitted = store.path("admitted");
        assert!(store.set(mode, UiValue::U64(0)));
        assert!(store.set(admitted, UiValue::Bool(true)));
        let mount = package(source)
            .mount("Main", &mut tree, &mut store, options(&[mode, admitted]))
            .unwrap();
        Self {
            tree,
            store,
            mount,
            mode,
            admitted,
            text: TextLayoutCache::new(),
            paint: PaintCache::new(),
            draw: DrawList::new(),
        }
    }

    fn mode(&mut self, mode: &str) {
        let ordinal = match mode {
            "First" => 0,
            "Second" => 1,
            "Third" => 2,
            _ => panic!("unknown Mode {mode}"),
        };
        let _ = self.store.set(self.mode, UiValue::U64(ordinal));
    }

    fn reload(&mut self, source: &str) {
        self.mount
            .reload(
                &package(source),
                "Main",
                &mut self.tree,
                &mut self.store,
                options(&[self.mode, self.admitted]),
            )
            .unwrap();
    }

    fn frame(&mut self, epoch: u64, dt: f32) -> SurfaceFrameResult {
        self.mount.flush(&mut self.tree, &mut self.store).unwrap();
        let input = SurfaceFrameInput::new(
            self.mount.root(),
            ViewportMetrics::new([240.0, 50.0]),
            1.0,
            dt,
        )
        .with_frame_epoch(epoch);
        SurfaceFrame::new(
            &mut self.tree,
            &mut self.store,
            &mut self.text,
            &mut self.paint,
            &mut self.draw,
        )
        .finish(input, |input, tree, text| {
            input.layout(tree, text);
            None
        })
    }

    fn node(&self, handle: &str) -> NodeId {
        self.mount
            .named_node(handle)
            .unwrap_or_else(|| panic!("missing retained handle {handle}"))
    }

    fn opacity(&self, node: NodeId) -> f32 {
        self.tree.style(node).unwrap().opacity
    }
}

#[test]
fn wait_exit_releases_on_the_finite_clock_despite_authored_infinite_animation() {
    let mut ui = Harness::new(SOURCE);
    let old = ui.node("old");
    let steady = ui.node("steady");
    ui.frame(1, 0.05);
    let old_bounds = ui
        .tree
        .bounds(old)
        .expect("the outgoing node must occupy its initial layout slot");
    let old_transform = ui.tree.transform(old).unwrap();
    assert!(ui.tree.animation_running(old));
    assert!(ui.tree.drain_cues().next().is_none());

    ui.mode("Second");
    let origin = (ChangeSource::Gamepad, SeatId(3));
    ui.tree
        .with_cue_origin(origin, |tree| ui.mount.flush(tree, &mut ui.store))
        .unwrap();
    let new = ui.node("new");
    assert!(ui.tree.is_exiting_snapshot(old));
    assert!(
        !ui.tree
            .trigger(old, &EventKind::Click, ChangeSource::Programmatic)
    );
    assert_eq!(ui.opacity(new), 0.0);

    assert!(ui.frame(2, 0.125).motion_busy());
    assert_eq!(ui.tree.bounds(old), Some(old_bounds));
    assert_eq!(ui.tree.bounds(new).unwrap().x, old_bounds.x);
    assert_eq!(ui.tree.transform(old), Some(old_transform));
    assert!(ui.tree.animation_running(steady));
    assert!(ui.tree.drain_cues().next().is_none());
    let exit = ui.opacity(old);
    let steady_sample = ui.tree.transform(steady).unwrap();
    assert!((0.35..0.4).contains(&exit));
    ui.frame(2, 0.5);
    assert_eq!(ui.opacity(old), exit);
    assert_eq!(ui.tree.transform(steady), Some(steady_sample));
    ui.frame(1, 0.5);
    assert_eq!(ui.opacity(old), exit);
    assert_eq!(ui.tree.transform(steady), Some(steady_sample));

    ui.frame(3, 0.075);
    assert!(ui.tree.kind(old).is_none());
    assert!(ui.opacity(new) < 1e-6);
    assert!(ui.tree.animation_running(steady));
    let cues: Vec<_> = ui.tree.drain_cues().collect();
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].cue().0.as_str(), "motion/arrival");
    assert_eq!((cues[0].source_kind(), cues[0].seat()), origin);
    ui.frame(3, 0.5);
    assert!(ui.tree.drain_cues().next().is_none());
    ui.frame(4, 0.1);
    assert!((0.24..0.26).contains(&ui.opacity(new)));
}

#[test]
fn wait_exit_with_only_an_infinite_animation_opens_at_commit() {
    let source = SOURCE.replace(
        r#"&old { play outgoing duration: 200ms curve: .linear phase: .exit }"#,
        "",
    );
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.05);
    let old = ui.node("old");
    let steady = ui.node("steady");
    assert!(ui.tree.animation_running(old));
    ui.mode("Second");
    ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert!(!ui.tree.is_exiting_snapshot(old));
    assert!(ui.tree.kind(old).is_none());
    assert!(ui.tree.animation_running(steady));
    assert_eq!(
        ui.tree.drain_cues().next().unwrap().cue().0.as_str(),
        "motion/arrival"
    );
    ui.frame(2, 0.1);
    assert!((0.24..0.26).contains(&ui.opacity(ui.node("new"))));
}

#[test]
fn an_enum_expression_observes_the_selected_case_without_retriggering() {
    for expression in [
        r#"(mode == .First) ? Mode::First : Mode::Second"#,
        "match mode { .First => Mode::First, .Second | .Third => Mode::Second }",
    ] {
        let source = SOURCE.replace("flow(mode)", &format!("flow({expression})"));
        let mut ui = Harness::new(&source);
        ui.frame(1, 0.05);
        assert!(ui.tree.drain_cues().next().is_none());
        ui.mode("Second");
        ui.frame(2, 0.3);
        let new = ui.node("new");
        assert!((0.24..0.26).contains(&ui.opacity(new)));
        assert_eq!(
            ui.tree.drain_cues().next().unwrap().cue().0.as_str(),
            "motion/arrival"
        );
        ui.mode("Third");
        ui.frame(3, 0.1);
        assert_eq!(ui.node("new"), new);
        assert!((0.49..0.51).contains(&ui.opacity(new)));
        assert!(ui.tree.drain_cues().next().is_none());
    }
}

#[test]
fn interrupt_blends_from_live_sample_and_reduced_motion_settles() {
    let mut ui = Harness::new(SOURCE);
    ui.frame(1, 0.0);
    ui.mode("Second");
    ui.frame(2, 0.3);
    let new = ui.node("new");
    let sampled = ui.opacity(new);
    assert!((0.24..0.26).contains(&sampled), "sample {sampled}");
    ui.tree.drain_cues().for_each(drop);
    ui.mode("Third");
    ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert_eq!(ui.opacity(new), sampled);
    let cues: Vec<_> = ui.tree.drain_cues().map(|cue| cue.into_cue().0).collect();
    assert_eq!(cues, ["motion/interruption"]);
    ui.tree.set_reduced_motion(true);
    ui.frame(3, 0.5);
    assert_eq!(ui.opacity(new), 0.25);
    assert!(ui.tree.drain_cues().next().is_none());
}

#[test]
fn interruption_carries_the_live_tangent_and_spring_settles_beyond_authored_duration() {
    let mut ui = Harness::new(
        r#"@fret(1)
export enum Mode { First, Second, Third }
extern readonly mode: Mode = "mode"
extern readonly admitted: Bool = "admitted"
keyframes outbound { from { x: 0px } to { x: 80px } }
keyframes rebound { from { x: 80px } to { x: 5px } }
export component Main() {
    choreography flow(mode) {
        from .First -> .Second { &card { play outbound duration: 500ms curve: .linear } }
        from .Second -> .Third { &card { play rebound duration: 50ms curve: .spring(500ms, 1) } }
    }
    frame &card(w: 20px, h: 20px, x: 5px)
}
"#,
    );
    ui.frame(1, 0.0);
    let card = ui.node("card");
    let x = |tree: &UiTree| tree.transform(card).unwrap().translate[0];
    ui.mode("Second");
    ui.frame(2, 0.25);
    let position = x(&ui.tree);
    assert_eq!(position, 40.0);

    ui.mode("Third");
    ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert_eq!(x(&ui.tree), position);
    assert_eq!(ui.frame(3, 0.001).wake(), WakeDemand::ContinuousFrame);
    let velocity = (x(&ui.tree) - position) / 0.001;
    assert!((145.0..=165.0).contains(&velocity), "velocity {velocity}");
    assert_eq!(ui.frame(4, 0.06).wake(), WakeDemand::ContinuousFrame);
    assert!(x(&ui.tree) > 10.0);
    assert_eq!(ui.frame(5, 2.0).wake(), WakeDemand::Parked);
    assert_eq!(x(&ui.tree), 5.0);
}

const DELAYED: &str = r#"@fret(1)
export enum Mode { First, Second, Third }
extern readonly mode: Mode = "mode"
extern readonly admitted: Bool = "admitted"
keyframes fade { from { opacity: 0.25 } to { opacity: 1 } }
export component Main() {
    choreography flow(mode) {
        from .First -> .Second {
            &card { play fade duration: 250ms curve: .linear at 500ms }
            cue("motion/arrival") at 125ms
        }
    }
    frame &card(w: 20px, h: 20px)
}
"#;

#[test]
fn choreography_delay_wakes_for_the_next_marker_and_then_for_interpolation() {
    let mut ui = Harness::new(DELAYED);
    let now = 5_000_000_000;
    ui.tree.sample_frame_time(now);
    ui.frame(1, 0.0);
    ui.mode("Second");
    let started = ui.frame(2, 0.0);
    assert_eq!(
        started.wake(),
        WakeDemand::OneShotDeadline {
            deadline_ns: now + 125_000_000
        }
    );
    assert!(!started.motion_busy());
    assert_eq!(ui.opacity(ui.node("card")), 0.25);

    ui.tree.sample_frame_time(now + 125_000_000);
    assert_eq!(
        ui.frame(3, 0.125).wake(),
        WakeDemand::OneShotDeadline {
            deadline_ns: now + 500_000_000
        }
    );
    assert_eq!(
        ui.tree.drain_cues().next().unwrap().cue().0.as_str(),
        "motion/arrival"
    );
    ui.tree.sample_frame_time(now + 500_000_000);
    assert_eq!(ui.frame(4, 0.375).wake(), WakeDemand::ContinuousFrame);
    ui.tree.sample_frame_time(now + 750_000_000);
    assert_eq!(ui.frame(5, 0.25).wake(), WakeDemand::Parked);
}

#[test]
fn choreography_cue_uses_the_clock_of_the_playing_epoch() {
    use fret_data::{UiBlueprint, patch::MountOptions};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    tree.set_cue_capacity(4);
    let mode = store.path("mode");
    let admitted = store.path("admitted");
    assert!(store.set(mode, UiValue::U64(0)));
    assert!(store.set(admitted, UiValue::Bool(true)));
    let mut mount = UiBlueprint::from_package_files("", package_files(DELAYED))
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let root = mount.root();
    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    let mut frame = |tree: &mut UiTree, store: &mut DataStore, epoch, dt| {
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([80.0, 40.0]), 1.0, dt)
            .with_frame_epoch(epoch);
        SurfaceFrame::new(tree, store, &mut text, &mut paint, &mut draw).finish(
            input,
            |input, tree, text| {
                input.layout(tree, text);
                None
            },
        )
    };
    frame(&mut tree, &mut store, 1, 0.5);
    let instance = mount.root_instance();
    assert!(mount.set_choreography_clock_domain(
        &tree,
        &mut store,
        instance,
        "flow",
        ClockDomain::Sim
    ));
    assert!(store.set(mode, UiValue::U64(1)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(mount.set_choreography_clock_domain(
        &tree,
        &mut store,
        instance,
        "flow",
        ClockDomain::Real
    ));

    let _ = tree.catch_up_animations(1.0, 0.0);
    assert_eq!(
        frame(&mut tree, &mut store, 2, 0.0).wake(),
        WakeDemand::ContinuousFrame
    );
    assert!(tree.drain_cues().next().is_none());
    let _ = tree.catch_up_animations(1.0, 0.25);
    assert_eq!(
        frame(&mut tree, &mut store, 3, 0.0).wake(),
        WakeDemand::ContinuousFrame
    );
    let cue = tree.drain_cues().next().unwrap();
    assert_eq!(cue.cue().0.as_str(), "motion/arrival");
    assert_eq!(cue.subframe_offset_s(), 0.5);

    let card = mount.named_node("card").unwrap();
    for epoch in 4..18 {
        let _ = tree.catch_up_animations(0.001, 1.0 / 60.0);
        assert_eq!(
            frame(&mut tree, &mut store, epoch, 0.0).wake(),
            WakeDemand::ContinuousFrame
        );
        assert_eq!(tree.style(card).unwrap().opacity, 0.25);
    }
    // Fifteen rounded 60 Hz ticks land within nanoseconds of the start.
    let _ = tree.catch_up_animations(0.001, 1.0 / 60.0);
    assert_eq!(
        frame(&mut tree, &mut store, 18, 0.0).wake(),
        WakeDemand::ContinuousFrame
    );
    assert!((0.25..0.250_001).contains(&tree.style(card).unwrap().opacity));
    let _ = tree.catch_up_animations(0.001, 1.0 / 60.0);
    assert_eq!(
        frame(&mut tree, &mut store, 19, 0.0).wake(),
        WakeDemand::ContinuousFrame
    );
    assert!((0.29..0.31).contains(&tree.style(card).unwrap().opacity));
    let _ = tree.catch_up_animations(0.001, 0.5);
    assert_eq!(
        frame(&mut tree, &mut store, 20, 0.0).wake(),
        WakeDemand::Parked
    );
    assert!(tree.drain_cues().next().is_none());
}

#[test]
fn a_separately_presented_mount_root_observes_its_choreography_wake() {
    let mut ui = Harness::new(DELAYED);
    let root = ui.mount.root();
    let outer = ui.tree.spawn(fret_core::NodeKind::Box, Default::default());
    ui.tree.append_child(outer, root).unwrap();
    assert_eq!(ui.tree.interaction_root(root), outer);
    assert_eq!(ui.frame(1, 0.0).wake(), WakeDemand::Parked);

    ui.mode("Second");
    assert!(matches!(
        ui.frame(2, 0.0).wake(),
        WakeDemand::OneShotDeadline { .. }
    ));
    assert_eq!(ui.frame(3, 0.6).wake(), WakeDemand::ContinuousFrame);
    assert_eq!(
        ui.tree
            .surface_wake_demand(outer, ui.tree.frame_monotonic_ns())
            .demand(),
        WakeDemand::ContinuousFrame
    );
    assert!((0.54..0.56).contains(&ui.opacity(ui.node("card"))));
    assert_eq!(ui.frame(4, 0.2).wake(), WakeDemand::Parked);
    assert_eq!(
        ui.tree
            .surface_wake_demand(outer, ui.tree.frame_monotonic_ns())
            .demand(),
        WakeDemand::Parked
    );
}

#[test]
fn exit_spring_emits_its_terminal_marker_at_the_lease_cap() {
    let source = SOURCE
        .replace("handoff: .wait_exit", "handoff: .overlap(300ms)")
        .replace(
            "duration: 200ms curve: .linear phase: .exit",
            "duration: 200ms curve: .spring(800ms, 0.1) phase: .exit",
        )
        .replace(
            "to { opacity: 0 } }",
            "to { opacity: 0; emit finished() } }",
        );
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    let old = ui.node("old");
    ui.mode("Second");
    ui.frame(2, 0.25);
    assert!(ui.tree.is_exiting_snapshot(old));
    assert!(ui.tree.drain_actions().next().is_none());
    ui.frame(3, 0.06);
    assert!(ui.tree.kind(old).is_none());
    let actions: Vec<_> = ui.tree.drain_actions().collect();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { source, action, .. }]
        if *source == old && ui.store.action_interner().resolve(*action) == Some("finished"))
    );
    ui.frame(4, 1.0);
    assert!(ui.tree.drain_actions().next().is_none());
}

#[test]
fn marker_only_exit_holds_wait_exit_until_its_last_crossing() {
    let source = SOURCE.replace(
        "keyframes outgoing { from { opacity: 1 } to { opacity: 0 } }",
        "keyframes outgoing { to { emit finished() } }",
    );
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    let old = ui.node("old");
    ui.mode("Second");
    ui.frame(2, 0.125);
    let new = ui.node("new");
    assert!(ui.tree.is_exiting_snapshot(old));
    assert_eq!(ui.opacity(new), 0.0);
    assert!(ui.tree.drain_actions().next().is_none());
    assert!(ui.tree.drain_cues().next().is_none());
    ui.frame(3, 0.125);
    assert!(ui.tree.kind(old).is_none());
    assert!((0.124..0.126).contains(&ui.opacity(new)));
    let actions: Vec<_> = ui.tree.drain_actions().collect();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { source, action, .. }]
        if *source == old && ui.store.action_interner().resolve(*action) == Some("finished"))
    );
    assert_eq!(
        ui.tree.drain_cues().next().unwrap().cue().0,
        "motion/arrival"
    );
}

#[test]
fn delayed_enter_spring_settles_and_emits_within_the_total_track_budget() {
    let source = DELAYED
        .replace(
            "curve: .linear at 500ms",
            "curve: .spring(800ms, 0.001) at 59s",
        )
        .replace("to { opacity: 1 }", "to { opacity: 1; emit finished() }")
        .replace(
            "keyframes fade",
            "action finished() = \"finished\"\nkeyframes fade",
        );
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    ui.mode("Second");
    let started = ui.frame(2, 59.5);
    assert_eq!(started.wake(), WakeDemand::ContinuousFrame);
    let card = ui.node("card");
    assert_ne!(ui.opacity(card), 0.25);
    assert!(ui.tree.drain_actions().next().is_none());
    assert_eq!(ui.frame(3, 0.5).wake(), WakeDemand::Parked);
    let actions: Vec<_> = ui.tree.drain_actions().collect();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { source, action, .. }]
        if *source == card && ui.store.action_interner().resolve(*action) == Some("finished"))
    );
}

#[test]
fn choreography_mount_rejects_springs_with_nonpositive_damping() {
    for damping in ["0", "-0.25"] {
        let source = DELAYED.replace(
            "curve: .linear",
            &format!("curve: .spring(800ms, {damping})"),
        );
        let bundle = package(&source);
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mode = store.path("mode");
        let admitted = store.path("admitted");
        assert!(store.set(mode, UiValue::U64(0)));
        assert!(store.set(admitted, UiValue::Bool(true)));
        assert!(matches!(
            bundle.mount("Main", &mut tree, &mut store, options(&[mode, admitted])),
            Err(fret_data::runtime::BundleError::Load(
                fret_loader::LoadError::InvalidHeaderOrDigest
            ))
        ));
    }
}

#[test]
fn overlap_keeps_the_outgoing_pose_only_for_its_finite_lease() {
    let source = SOURCE
        .replace("handoff: .wait_exit", "handoff: .overlap(300ms)")
        .replace(
            "duration: 200ms curve: .linear phase: .exit",
            "duration: 100ms curve: .linear phase: .exit",
        );
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    let old = ui.node("old");
    ui.mode("Second");
    ui.frame(2, 0.125);
    assert_eq!(ui.opacity(old), 0.0);
    assert!((0.30..0.33).contains(&ui.opacity(ui.node("new"))));
    assert_eq!(
        ui.tree.drain_cues().next().unwrap().cue().0.as_str(),
        "motion/arrival"
    );
    ui.frame(3, 0.19);
    assert!(ui.tree.kind(old).is_none());
}

#[test]
fn failed_reload_preserves_the_running_epoch_and_its_pending_cue() {
    let mut ui = Harness::new(SOURCE);
    ui.frame(1, 0.0);
    ui.mode("Second");
    ui.frame(2, 0.3);
    let new = ui.node("new");
    let sampled = ui.opacity(new);
    assert!((0.24..0.26).contains(&sampled));
    ui.tree.drain_cues().for_each(drop);

    let replacement = package(&SOURCE.replace("component Main()", "component Other()"));
    let error = ui
        .mount
        .reload(
            &replacement,
            "Main",
            &mut ui.tree,
            &mut ui.store,
            options(&[ui.mode, ui.admitted]),
        )
        .unwrap_err();
    assert_eq!(error.diagnostic_code(), "E408");
    assert_eq!(ui.opacity(new), sampled);
    assert!(ui.tree.drain_cues().next().is_none());

    ui.frame(3, 0.26);
    assert!((0.89..0.91).contains(&ui.opacity(new)));
    assert_eq!(
        ui.tree.drain_cues().next().unwrap().cue().0.as_str(),
        "motion/late"
    );
}

#[test]
fn unrelated_reload_preserves_the_running_handoff_and_its_pending_markers() {
    assert_running_handoff_survives_reload(false);
}

#[test]
fn streaming_reload_preserves_the_running_handoff_in_an_anonymous_component() {
    assert_running_handoff_survives_reload(true);
}

fn assert_running_handoff_survives_reload(streaming: bool) {
    let source = SOURCE
        .replace(
            "keyframes outgoing { from { opacity: 1 } to { opacity: 0 } }",
            r#"keyframes outgoing { from { opacity: 1; emit started() } to { opacity: 0 } }"#,
        )
        .replace(
            "keyframes incoming { from { opacity: 0 } to { opacity: 1 } }",
            r#"keyframes incoming { from { opacity: 0 } to { opacity: 1; emit finished() } }"#,
        );
    let source = if streaming {
        source
            .replace("export component Main()", "component Panel()")
            .replace("button &old(w:", r#"button &old(key: "old", w:"#)
            .replace("button &new(w:", r#"button &new(key: "new", w:"#)
            + r#"
export component Main() {
    col {
        col { text("Earlier prose") }
        Panel()
    }
}
"#
    } else {
        source
    };
    let node = |ui: &Harness, name| {
        if streaming {
            ui.tree.find_by_key(ui.mount.root(), name).unwrap()
        } else {
            ui.node(name)
        }
    };
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    let old = node(&ui, "old");
    let old_bounds = ui
        .tree
        .bounds(old)
        .expect("the outgoing node must occupy its initial layout slot");
    ui.mode("Second");
    let origin = (ChangeSource::Gamepad, SeatId(3));
    ui.tree
        .with_cue_origin(origin, |tree| ui.mount.flush(tree, &mut ui.store))
        .unwrap();
    assert!(
        matches!(ui.tree.drain_actions().next(), Some(UiAction::Trigger { source, action, source_kind, seat, .. })
        if source == old && ui.store.action_interner().resolve(action) == Some("started") && (source_kind, seat) == origin)
    );
    ui.frame(2, 0.125);
    let new = node(&ui, "new");
    let exit_sample = ui.opacity(old);
    assert!((0.35..0.4).contains(&exit_sample));
    assert!(ui.tree.drain_cues().next().is_none());

    if streaming {
        let revised = source.replace(
            r#"text("Earlier prose")"#,
            r#"text("Earlier prose"); text("Appended prose")"#,
        );
        ui.mount
            .reload_streaming(
                &package(&revised),
                "Main",
                &mut ui.tree,
                &mut ui.store,
                options(&[ui.mode, ui.admitted]),
            )
            .unwrap();
    } else {
        let revised = source.replace(
            "from .First -> .Second {",
            r#"from .Third -> .First {
            &steady { transition .opacity duration: 80ms curve: .linear }
            cue("motion/unrelated") at 0ms
        }
        from .First -> .Second {"#,
        );
        ui.reload(&revised);
    }
    assert_eq!(node(&ui, "new"), new);
    assert_eq!(ui.tree.bounds(old), Some(old_bounds));
    assert!(ui.tree.is_exiting_snapshot(old));
    assert_eq!(ui.opacity(old), exit_sample);
    assert_eq!(ui.opacity(new), 0.0);
    assert!(ui.tree.drain_cues().next().is_none());

    ui.frame(3, 0.1);
    assert!(ui.tree.kind(old).is_none());
    assert!((0.06..0.07).contains(&ui.opacity(new)));
    let arrival: Vec<_> = ui.tree.drain_cues().collect();
    assert_eq!(arrival.len(), 1);
    assert_eq!(arrival[0].cue().0, "motion/arrival");
    assert_eq!((arrival[0].source_kind(), arrival[0].seat()), origin);

    ui.frame(4, 0.4);
    assert_eq!(ui.opacity(new), 0.25);
    let cues: Vec<_> = ui.tree.drain_cues().collect();
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].cue().0, "motion/late");
    assert_eq!((cues[0].source_kind(), cues[0].seat()), origin);
    assert!(
        matches!(ui.tree.drain_actions().next(), Some(UiAction::Trigger { source, action, source_kind, seat, .. })
        if source == new && ui.store.action_interner().resolve(action) == Some("finished") && (source_kind, seat) == origin)
    );
    ui.frame(5, 0.2);
    assert!(ui.tree.drain_cues().next().is_none());
}

#[test]
fn reload_retires_changed_choreography_declarations_and_edges() {
    for (before, after) in [
        ("choreography flow(mode)", "choreography renamed(mode)"),
        (
            "flow(mode)",
            r#"flow((mode == .Third) ? Mode::Third : Mode::Second)"#,
        ),
        ("from .First -> .Second", "from .Third -> .Second"),
        ("handoff: .wait_exit", "handoff: .overlap(100ms)"),
        ("cue(\"motion/late\") at 350ms", ""),
        (
            "keyframes incoming { from { opacity: 0 } to { opacity: 1 } }",
            "keyframes incoming { from { opacity: 0 } to { opacity: 0.75 } }",
        ),
    ] {
        let mut ui = Harness::new(SOURCE);
        ui.frame(1, 0.0);
        let old = ui.node("old");
        ui.mode("Second");
        ui.frame(2, 0.125);
        let new = ui.node("new");
        assert!(ui.tree.kind(old).is_some());
        assert_eq!(ui.opacity(new), 0.0);

        ui.reload(&SOURCE.replace(before, after));
        assert_eq!(ui.node("new"), new);
        assert!(ui.tree.kind(old).is_none(), "edit to {before}");
        assert_eq!(ui.opacity(new), 0.25, "edit to {before}");
        ui.frame(3, 0.6);
        assert!(ui.tree.drain_cues().next().is_none(), "edit to {before}");

        ui.mode("Third");
        ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
        let cues: Vec<_> = ui.tree.drain_cues().map(|cue| cue.into_cue().0).collect();
        assert_eq!(cues, ["motion/interruption"], "edit to {before}");
    }
}

#[test]
fn reload_retires_playback_when_the_linked_site_gets_a_new_occupant() {
    let source = SOURCE;
    let mut ui = Harness::new(source);
    ui.frame(1, 0.0);
    let old = ui.node("old");
    ui.mode("Second");
    ui.frame(2, 0.125);
    let new = ui.node("new");
    assert!(ui.tree.kind(old).is_some());

    ui.reload(&source.replace("&new", "&replacement"));
    assert_ne!(ui.node("replacement"), new);
    assert!(ui.tree.kind(new).is_none());
    assert!(ui.tree.kind(old).is_none());
    ui.frame(3, 0.6);
    assert!(ui.tree.drain_cues().next().is_none());
}

#[test]
fn reload_retires_playback_for_a_replaced_component_instance() {
    let source = SOURCE.replace(
        "export component Main() {",
        "export component Main() { Panel &panel() }\ncomponent Panel() {",
    );
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    let panel = ui.node("panel");
    let old = ui.tree.children(panel)[0];
    ui.mode("Second");
    ui.frame(2, 0.125);
    let new = ui.tree.children(panel)[1];
    assert!(ui.tree.is_exiting_snapshot(old));

    ui.reload(&source.replace("Panel &panel()", "Panel &replacement()"));
    let replacement = ui.node("replacement");
    assert_ne!(ui.tree.children(replacement)[1], new);
    assert!(ui.tree.kind(old).is_none());
    ui.frame(3, 0.6);
    assert!(ui.tree.drain_cues().next().is_none());
}

#[test]
fn a_reopened_site_seeds_its_new_generation_from_the_retiring_pose() {
    let source = SOURCE
        .replace("from .Second -> .Third", "from .Second -> .First")
        .replace("&new { play interruption", "&old { play interruption");
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    let old = ui.node("old");
    ui.mode("Second");
    ui.frame(2, 0.125);
    let interrupted = ui.opacity(old);
    assert!((0.35..0.4).contains(&interrupted));
    ui.mode("First");
    ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    let reopened = ui.node("old");
    assert_eq!(reopened, old);
    assert!(!ui.tree.is_exiting_snapshot(old));
    assert_eq!(ui.opacity(reopened), interrupted);
    let cues: Vec<_> = ui.tree.drain_cues().map(|cue| cue.into_cue().0).collect();
    assert_eq!(cues, ["motion/interruption"]);
}

#[test]
fn a_saturated_cue_queue_retries_the_crossing_once() {
    let source = SOURCE.replace(
        "cue(\"motion/late\") at 350ms",
        "cue(\"motion/late\") at 0ms",
    );
    let mut ui = Harness::new(&source);
    ui.tree.set_cue_capacity(1);
    ui.frame(1, 0.0);
    ui.mode("Second");
    ui.frame(2, 0.21);
    let mut cues = ui.tree.drain_cues();
    assert_eq!(cues.next().unwrap().cue().0.as_str(), "motion/arrival");
    assert!(cues.next().is_none());
    drop(cues);
    ui.frame(2, 0.5);
    let mut cues = ui.tree.drain_cues();
    assert_eq!(cues.next().unwrap().cue().0.as_str(), "motion/late");
    assert!(cues.next().is_none());
    drop(cues);
    ui.frame(3, 0.5);
    assert!(ui.tree.drain_cues().next().is_none());
}

#[test]
fn choreography_reports_the_crossing_inside_a_split_real_frame() {
    let source = SOURCE.replace("handoff: .wait_exit", "").replace(
        "cue(\"motion/late\") at 350ms",
        "cue(\"motion/late\") at 250ms",
    );
    let mut ui = Harness::new(&source);
    ui.frame(1, 0.0);
    ui.mode("Second");
    ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert!(
        ui.tree
            .drain_cues()
            .any(|cue| cue.cue().0.as_str() == "motion/arrival")
    );
    assert!(ui.tree.catch_up_animations(0.5, 0.1));
    ui.frame(2, 0.0);
    let cues: Vec<_> = ui.tree.drain_cues().collect();
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].cue().0.as_str(), "motion/late");
    assert_eq!(cues[0].subframe_offset_s(), 0.25);
}

#[test]
fn unrelated_reload_preserves_a_queued_crossing_after_the_exit_lease_ends() {
    let source = SOURCE.replace(
        "cue(\"motion/late\") at 350ms",
        "cue(\"motion/late\") at 0ms",
    );
    let mut ui = Harness::new(&source);
    ui.tree.set_cue_capacity(1);
    ui.frame(1, 0.0);
    let old = ui.node("old");
    ui.mode("Second");
    ui.frame(2, 0.21);
    assert!(ui.tree.kind(old).is_none());

    ui.reload(&source.replace("w: 30px", "w: 32px"));
    assert!(
        ui.tree
            .drain_cues()
            .map(|cue| cue.into_cue().0)
            .eq(["motion/arrival"])
    );
    ui.frame(2, 0.0);
    assert!(
        ui.tree
            .drain_cues()
            .map(|cue| cue.into_cue().0)
            .eq(["motion/late"])
    );
    ui.frame(3, 0.5);
    assert!(ui.tree.drain_cues().next().is_none());
}

#[test]
fn saturated_exit_releases_only_its_generation_while_enter_and_sibling_continue() {
    let source = SOURCE
        .replace(
            "handoff: .wait_exit",
            "&second_old { play outgoing duration: 200ms curve: .linear phase: .exit }",
        )
        .replace(
            "button &old(",
            "button &second_old(w: 20px,h: 20px)\n            button &old(",
        )
        .replace("to { opacity: 0 }", "to { opacity: 0; emit finished() }");
    let mut ui = Harness::new(&source);
    assert!(ui.tree.reserve_exit_snapshots(1));
    ui.frame(1, 0.);
    let old = [ui.node("old"), ui.node("second_old")];
    ui.mode("Second");
    ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    let new = ui.node("new");
    assert_eq!(
        old.iter()
            .filter(|&&id| ui.tree.is_exit_snapshot_root(id))
            .count(),
        1
    );
    let survivor = old
        .into_iter()
        .find(|&id| ui.tree.is_exit_snapshot_root(id))
        .unwrap();
    assert_eq!(ui.tree.drain_actions().count(), 1);
    assert!(ui.frame(2, 0.1).motion_busy());
    assert!((ui.opacity(survivor) - 0.5).abs() < 0.01);
    assert!((ui.opacity(new) - 0.25).abs() < 0.01);
    assert_eq!(ui.tree.drain_actions().count(), 0);
    ui.frame(3, 0.11);
    assert_eq!(ui.tree.drain_actions().count(), 1);
    assert!(!ui.tree.is_exiting_snapshot(survivor));
    assert!((ui.opacity(new) - 0.525).abs() < 0.01);
}

#[test]
fn nullable_edge_observer() {
    let source = r#"@fret(1)
export enum Mode { First, Second, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19 }
extern readonly mode: Mode? = "mode"
extern readonly admitted: Bool = "admitted"
action outgoing_click() = "outgoing_click"
action started() = "started"
action finished() = "finished"
export component Main() {
    choreography flow(mode) {
        from Mode::First -> null { cue("motion/arrival") at 0ms }
        from null -> .V19 { cue("motion/late") at 0ms }
    }
    text("mode")
}"#;
    let mut ui = Harness::new(source);
    ui.frame(1, 0.01);
    assert!(ui.tree.drain_cues().next().is_none());
    for (epoch, value, expected) in [
        (2, UiValue::Null, Some("motion/arrival")),
        (3, UiValue::U64(19), Some("motion/late")),
        (4, UiValue::U64(1), None),
        (5, UiValue::Null, None),
        (6, UiValue::Null, None),
    ] {
        let _ = ui.store.set(ui.mode, value);
        ui.frame(epoch, 0.01);
        assert!(ui.tree.drain_cues().map(|c| c.cue().0.clone()).eq(expected));
    }
}

#[test]
fn edge_states_are_checked_against_the_observer() {
    for (ty, from, to) in [
        ("Mode?", "true", "null"),
        ("Mode?", "null", "false"),
        ("Mode", ".First", "null"),
        ("Mode?", "Other::First", "null"),
        ("Bool", "false", "null"),
    ] {
        let source = format!(
            r#"@fret(1)
enum Mode {{ First, Second }}
enum Other {{ First, Second }}
extern readonly mode:{ty} = "mode"
export component Main() {{
 choreography flow(mode) {{ from {from} -> {to} {{ cue("motion/arrival") at 0ms }} }}
 text("a")
}}"#
        );

        let mut fs = MemoryPackageFs::new();
        for (name, bytes) in package_files(&source) {
            fs.insert_bytes(name, bytes);
        }
        let output = compile_package(&fs, "", None, &CompileOptions::default());
        assert!(output.fretb.is_none(), "{source}");
        assert!(
            output.diagnostics.iter().any(|d| d.code == "E205"),
            "{:?}",
            output.diagnostics
        );
    }
}
