use std::time::Duration;

use fret_core::{PseudoState, SeatId};
use fret_data::{DataStore, parse_blueprint};
use fret_test::{
    DEFAULT_TEMPORAL_SAMPLES_MS, Finder, FretTester, InteractiveStorySweep, SingleFocusOracle,
    StorySweepConfig, SweepDefectKind, TemporalCraftOracle, assert_atomic_appearance_snap,
    assert_atomic_appearance_snap_against_reference, assert_opaque_overlay_enter,
};

#[test]
fn temporal_oracle_accepts_opaque_overlay_and_rejects_translucent_fade() {
    const OPAQUE: &str = r##"@fret(1)
extern readonly open: Bool
keyframes slide_enter {
    from { transform: { y: -4dp } }
    to { transform: { y: 0dp } }
}
export component Scene() {
    col(w: 100%, h: 100%, bg: #18181B) {
        if open {
            frame(
                key: "panel",
                w: 220dp,
                h: 140dp,
                bg: #27272A,
                opacity: 1.0,
            ) {
                @animation(
                    frames: slide_enter,
                    duration: 120ms,
                    track: "panel.enter",
                    curve: .ease_out,
                    phase: .enter,
                )
                text("Opaque panel", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(OPAQUE).unwrap(),
        "Scene",
        (360.0, 240.0),
        &[],
        store,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();

    assert!(ui.store.set(open, true.into()));
    let report =
        assert_opaque_overlay_enter(&mut ui, &Finder::Key("panel"), DEFAULT_TEMPORAL_SAMPLES_MS);
    assert!(report.is_clean());
    assert!(report.min_opacity() >= 0.99);
    assert_eq!(
        report.samples().len(),
        DEFAULT_TEMPORAL_SAMPLES_MS.len() + 1
    );

    const TRANSLUCENT: &str = r##"@fret(1)
extern readonly open: Bool
keyframes fade_enter {
    from { opacity: 0.25 }
    to { opacity: 1.0 }
}
export component Scene() {
    col(w: 100%, h: 100%, bg: #18181B) {
        if open {
            frame(
                key: "panel",
                w: 220dp,
                h: 140dp,
                bg: #27272A,
            ) {
                @animation(
                    frames: fade_enter,
                    duration: 120ms,
                    track: "panel.enter",
                    curve: .linear,
                    phase: .enter,
                )
                text("Ghostly panel", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(TRANSLUCENT).unwrap(),
        "Scene",
        (360.0, 240.0),
        &[],
        store,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();

    assert!(ui.store.set(open, true.into()));
    let report = TemporalCraftOracle::new()
        .sample_overlay_enter(&mut ui, &Finder::Key("panel"))
        .unwrap();
    assert!(!report.is_clean());
    assert!(
        report.min_opacity() < 0.99,
        "expected translucent enter to be caught, got min_opacity={}",
        report.min_opacity()
    );
    assert!(!report.violations().is_empty());
}

#[test]
fn temporal_oracle_catches_wrapper_child_swap_and_midframe_dip_and_ignores_decorative_icon() {
    // 1. Opaque transparent-background border wrapper around a translucent inner panel MUST fail.
    const WRAPPER_BORDER_OPAQUE_CHILD_FADING: &str = r##"@fret(1)
extern readonly open: Bool
keyframes child_fade {
    from { opacity: 0.2 }
    to { opacity: 1.0 }
}
export component Scene() {
    col(w: 100%, h: 100%, bg: #18181B) {
        if open {
            frame(
                key: "overlay_wrapper",
                w: 240dp,
                h: 140dp,
                opacity: 1.0,
                border: { width: 1dp, color: #52525B },
            ) {
                frame(
                    key: "inner_panel",
                    w: 100%,
                    h: 100%,
                    bg: #27272A,
                ) {
                    @animation(
                        frames: child_fade,
                        duration: 120ms,
                        track: "inner.fade",
                        curve: .linear,
                        phase: .enter,
                    )
                    text("Fading inner panel", color: #FAFAFA)
                }
            }
        }
    }
}
"##;
    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(WRAPPER_BORDER_OPAQUE_CHILD_FADING).unwrap(),
        "Scene",
        (360.0, 240.0),
        &[],
        store,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.store.set(open, true.into()));
    let report = TemporalCraftOracle::new()
        .sample_overlay_enter(&mut ui, &Finder::Key("overlay_wrapper"))
        .unwrap();
    assert!(
        !report.is_clean(),
        "transparent border wrapper must not mask translucent inner panel: {}",
        report.format_diagnostics()
    );
    assert!(report.min_opacity() < 0.99);

    // 2. Opaque panel containing a small fading decorative child icon MUST pass (no false positive).
    const OPAQUE_PANEL_WITH_FADING_DECORATIVE_ICON: &str = r##"@fret(1)
extern readonly open: Bool
keyframes icon_fade {
    from { opacity: 0.4 }
    to { opacity: 1.0 }
}
export component Scene() {
    col(w: 100%, h: 100%, bg: #18181B) {
        if open {
            frame(
                key: "overlay_wrapper",
                w: 240dp,
                h: 140dp,
            ) {
                col(
                    key: "menu_panel",
                    w: 100%,
                    h: 100%,
                    bg: #27272A,
                    opacity: 1.0,
                    pad: 12dp,
                ) {
                    frame(key: "decor_icon", w: 16dp, h: 16dp, bg: #3B82F6) {
                        @animation(
                            frames: icon_fade,
                            duration: 120ms,
                            track: "icon.fade",
                            curve: .linear,
                            phase: .enter,
                        )
                    }
                    text("Opaque content", color: #FAFAFA)
                }
            }
        }
    }
}
"##;
    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(OPAQUE_PANEL_WITH_FADING_DECORATIVE_ICON).unwrap(),
        "Scene",
        (360.0, 240.0),
        &[],
        store,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.store.set(open, true.into()));
    let report = assert_opaque_overlay_enter(
        &mut ui,
        &Finder::Key("overlay_wrapper"),
        DEFAULT_TEMPORAL_SAMPLES_MS,
    );
    assert!(report.is_clean());
    assert!(report.min_opacity() >= 0.99);

    // 3. Panel opaque at t=0ms that dips translucent at t=16ms MUST fail.
    const MIDFRAME_DIP: &str = r##"@fret(1)
extern readonly open: Bool
keyframes dip_enter {
    0% { opacity: 1.0 }
    20% { opacity: 0.4 }
    100% { opacity: 1.0 }
}
export component Scene() {
    col(w: 100%, h: 100%, bg: #18181B) {
        if open {
            frame(
                key: "panel",
                w: 220dp,
                h: 140dp,
                bg: #27272A,
            ) {
                @animation(
                    frames: dip_enter,
                    duration: 80ms,
                    track: "panel.dip",
                    curve: .linear,
                    phase: .enter,
                )
                text("Dipping panel", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(MIDFRAME_DIP).unwrap(),
        "Scene",
        (360.0, 240.0),
        &[],
        store,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.store.set(open, true.into()));
    let report = TemporalCraftOracle::new()
        .sample_overlay_enter(&mut ui, &Finder::Key("panel"))
        .unwrap();
    assert!(
        !report.is_clean(),
        "t=0 opaque -> t=16ms translucent dip must fail: {}",
        report.format_diagnostics()
    );
    assert!(report.min_opacity() < 0.7);
}

#[test]
fn temporal_oracle_enforces_reference_backed_atomic_snap_and_rejects_noop_or_interpolation() {
    const ATOMIC: &str = r##"@fret(1)
extern readonly dark: Bool
export component Scene() {
    col(
        key: "surface",
        w: 100%,
        h: 100%,
        bg: dark ? #111317 : #FAFAFA,
        color: dark ? #F4F4F5 : #18181B,
        border: { width: 1px, color: dark ? #3F3F46 : #D4D4D8 },
    ) {
        text("Atomic snap", key: "label")
    }
}
"##;
    let mount_scene = |dark_val: bool| {
        let mut store = DataStore::new();
        let dark = store.path("dark");
        assert!(store.set(dark, dark_val.into()));
        let mut ui = FretTester::mount_with_store(
            parse_blueprint(ATOMIC).unwrap(),
            "Scene",
            (320.0, 180.0),
            &[],
            store,
        )
        .unwrap();
        ui.tree.set_reduced_motion(false);
        ui.pump(Duration::ZERO).unwrap();
        (ui, dark)
    };

    let (mut live, dark_path) = mount_scene(false);
    let (reference_dark, _) = mount_scene(true);
    let pairs = vec![
        (
            live.tree.find_by_key(live.root(), "surface").unwrap(),
            reference_dark
                .tree
                .find_by_key(reference_dark.root(), "surface")
                .unwrap(),
        ),
        (
            live.tree.find_by_key(live.root(), "label").unwrap(),
            reference_dark
                .tree
                .find_by_key(reference_dark.root(), "label")
                .unwrap(),
        ),
    ];

    // Positive: atomic transition matching independent dark reference passes with changed_nodes > 0.
    let report =
        assert_atomic_appearance_snap_against_reference(&mut live, &reference_dark, &pairs, |ui| {
            assert!(ui.store.set(dark_path, true.into()));
        });
    assert!(report.is_clean());
    assert!(report.is_reference_verified());
    assert_eq!(report.max_channel_delta(), 0.0);
    assert_eq!(report.changed_nodes(), 2);

    // Negative: broken no-op trigger MUST fail (both against reference AND single-scene)!
    let (mut noop_ui, _) = mount_scene(false);
    let noop_surface = noop_ui.tree.find_by_key(noop_ui.root(), "surface").unwrap();
    let noop_report = TemporalCraftOracle::new()
        .sample_atomic_appearance_snap(&mut noop_ui, &[noop_surface], |_| {})
        .unwrap();
    assert!(
        !noop_report.is_clean(),
        "no-op theme switch must fail appearance snap"
    );
    assert_eq!(noop_report.changed_nodes(), 0);

    let (mut noop_live, _) = mount_scene(false);
    let noop_pairs = vec![(
        noop_live
            .tree
            .find_by_key(noop_live.root(), "surface")
            .unwrap(),
        reference_dark
            .tree
            .find_by_key(reference_dark.root(), "surface")
            .unwrap(),
    )];
    let ref_noop_report = TemporalCraftOracle::new()
        .sample_atomic_appearance_snap_against_reference(
            &mut noop_live,
            &reference_dark,
            &noop_pairs,
            |_| {},
        )
        .unwrap();
    assert!(!ref_noop_report.is_clean());
    assert!(ref_noop_report.max_channel_delta() > 0.5);

    // Negative: interpolated background transition MUST fail.
    const INTERPOLATED: &str = r##"@fret(1)
extern readonly dark: Bool
export component Scene() {
    col(
        key: "surface",
        w: 100%,
        h: 100%,
        bg: dark ? #111317 : #FAFAFA,
    ) {
        @transition(prop: .bg, duration: 150ms, curve: .linear)
        text("Slow fade")
    }
}
"##;
    let mut store = DataStore::new();
    let dark = store.path("dark");
    assert!(store.set(dark, false.into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(INTERPOLATED).unwrap(),
        "Scene",
        (320.0, 180.0),
        &[],
        store,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();
    let surface = ui.tree.find_by_key(ui.root(), "surface").unwrap();

    let report = TemporalCraftOracle::new()
        .sample_atomic_appearance_snap(&mut ui, &[surface], |ui| {
            assert!(ui.store.set(dark, true.into()));
        })
        .unwrap();
    assert!(!report.is_clean());
    assert!(report.max_channel_delta() > 0.1);

    // Single-scene positive check remains ergonomic.
    let (mut single_ui, single_dark) = mount_scene(false);
    let single_surface = single_ui
        .tree
        .find_by_key(single_ui.root(), "surface")
        .unwrap();
    let single_report = assert_atomic_appearance_snap(&mut single_ui, &[single_surface], |ui| {
        assert!(ui.store.set(single_dark, true.into()));
    });
    assert!(single_report.is_clean());
}

#[test]
fn single_focus_oracle_catches_gray_low_alpha_double_and_cross_layer_rings_without_border_false_alarms()
 {
    // 1. Dual rings (outline + inset) fail in Light/Dark and pass in High Contrast.
    const DUAL_RING: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #141416) {
        text_input(
            key: "search-input",
            w: 180dp,
            h: 32dp,
            a11y_label: "Search",
            outline: { width: 2dp, offset: 1dp, color: #3B82F6 },
        )
        frame(
            key: "active-row",
            w: 180dp,
            h: 28dp,
            role: .option,
            a11y_label: "First match",
            box_shadow: { inset: true, spread: 2dp, color: #3B82F6 },
        ) {
            text("First match", color: #FAFAFA)
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(DUAL_RING).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let input = ui.tree.find_by_key(ui.root(), "search-input").unwrap();
    let row = ui.tree.find_by_key(ui.root(), "active-row").unwrap();
    assert!(ui.tree.set_focus_in(ui.root(), input));
    ui.tree.set_pseudo_state(row, PseudoState::ACTIVE, true);
    ui.pump(Duration::ZERO).unwrap();

    let oracle = SingleFocusOracle::new();
    let report = oracle.inspect_with_high_contrast(&ui, false);
    assert!(!report.is_clean(), "dual ring must fail in Light/Dark");
    assert_eq!(report.ring_hits().len(), 2);
    let diag = report.format_diagnostics();
    assert!(diag.contains("search-input") && diag.contains("active-row"));
    assert!(
        oracle
            .assert_unique_with_high_contrast(&ui, true)
            .is_clean()
    );

    // 2. Stray neutral gray 3dp ring (#A1A1A1 — App Light focus token) MUST be caught.
    const STRAY_GRAY_RING: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #FFFFFF) {
        button(
            key: "primary-btn",
            w: 140dp,
            h: 32dp,
            a11y_label: "Primary",
            outline: { width: 3dp, offset: 0dp, color: #A1A1A1 },
        ) { text("Primary", color: #18181B) }
        frame(
            key: "stray-gray-ring",
            w: 140dp,
            h: 32dp,
            outline: { width: 3dp, offset: 0dp, color: #A1A1A1 },
        ) { text("Stray", color: #18181B) }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(STRAY_GRAY_RING).unwrap(),
        "Scene",
        (320.0, 160.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = oracle.inspect_with_high_contrast(&ui, false);
    assert!(
        !report.is_clean(),
        "stray gray 3dp ring must be caught: {}",
        report.format_diagnostics()
    );
    assert_eq!(report.ring_hits().len(), 2);

    // 3. Low-alpha 0.20 invalid focus ring (App Light focus.invalid_alpha) MUST be caught.
    const LOW_ALPHA_RING: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #FFFFFF) {
        button(
            key: "focused-btn",
            w: 140dp,
            h: 32dp,
            a11y_label: "Save",
            outline: { width: 3dp, offset: 0dp, color: #A1A1A1 },
        ) { text("Save", color: #18181B) }
        button(
            key: "invalid-field",
            w: 140dp,
            h: 32dp,
            a11y_label: "Email",
            outline: { width: 3dp, offset: 0dp, color: #DC262633 },
        ) { text("Email", color: #18181B) }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(LOW_ALPHA_RING).unwrap(),
        "Scene",
        (320.0, 160.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = oracle.inspect_with_high_contrast(&ui, false);
    assert!(
        !report.is_clean(),
        "0.20 alpha invalid focus ring must be caught: {}",
        report.format_diagnostics()
    );
    assert_eq!(report.ring_hits().len(), 2);

    // 4. Static decorative colored border alongside one focus ring MUST NOT false-alarm.
    const DECORATIVE_BORDER: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #141416) {
        button(
            key: "focused-btn",
            w: 140dp,
            h: 32dp,
            a11y_label: "Focused",
            outline: { width: 2dp, offset: 1dp, color: #3B82F6 },
        ) { text("Focused", color: #FAFAFA) }
        frame(
            key: "accent-card",
            w: 140dp,
            h: 48dp,
            bg: #1E1E22,
            border: { width: 2dp, color: #3B82F6 },
        ) { text("Card", color: #FAFAFA) }
        // 12dp circular ColorMarkerSkin dot (2px white border + 1px dark #111214 contrast hairline)
        // must NOT false-alarm as a second focus ring.
        frame(
            w: 12dp,
            h: 12dp,
            border: { width: 2dp, color: #FAFAFA },
            outline: { width: 1dp, offset: 0dp, color: #111214 },
        ) {}
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(DECORATIVE_BORDER).unwrap(),
        "Scene",
        (320.0, 160.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = oracle.assert_unique_with_high_contrast(&ui, false);
    assert_eq!(report.ring_hits().len(), 1);

    // 5. Same node painting BOTH an outline ring AND an inset focus shadow MUST fail in Light/Dark.
    const DOUBLE_RING_SINGLE_NODE: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        button(
            key: "double-ring-btn",
            w: 160dp,
            h: 36dp,
            a11y_label: "Double",
            outline: { width: 2dp, offset: 1dp, color: #3B82F6 },
            box_shadow: { inset: true, spread: 2dp, color: #3B82F6 },
        ) { text("Double", color: #FAFAFA) }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(DOUBLE_RING_SINGLE_NODE).unwrap(),
        "Scene",
        (320.0, 140.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = oracle.inspect_with_high_contrast(&ui, false);
    assert!(
        !report.is_clean(),
        "single node painting both outline and inset ring must fail: {}",
        report.format_diagnostics()
    );
    assert_eq!(report.ring_hits().len(), 2);

    // 6. Cross-layer dual rings (main surface + popover layer) MUST fail AND multi-seat focus
    //    is tracked independently per SeatId.
    const CROSS_LAYER: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #141416) {
        popover(key: "pop", open: true) {
            button(
                key: "base-btn",
                w: 140dp,
                h: 32dp,
                a11y_label: "Base",
                outline: { width: 2dp, offset: 1dp, color: #3B82F6 },
            ) @wire(headless::Popover::Trigger) as part trigger { text("Base", color: #FAFAFA) }
            frame(key: "pop-panel", w: 160dp, h: 64dp, bg: #27272A, pad: 8dp) @wire(headless::Popover::Content) as part content {
                button(
                    key: "overlay-btn",
                    w: 120dp,
                    h: 32dp,
                    a11y_label: "Overlay",
                    outline: { width: 2dp, offset: 1dp, color: #3B82F6 },
                ) { text("Overlay", color: #FAFAFA) }
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(CROSS_LAYER).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let base_btn = ui.tree.find_by_key(ui.root(), "base-btn").unwrap();
    let overlay_btn = ui.tree.find_by_key(ui.root(), "overlay-btn").unwrap();
    assert!(ui.tree.set_focus_in(ui.root(), base_btn));
    ui.pump(Duration::ZERO).unwrap();

    let report = oracle.inspect_with_high_contrast(&ui, false);
    assert!(
        !report.is_clean(),
        "cross-layer dual rings must fail: {}",
        report.format_diagnostics()
    );
    assert_eq!(report.ring_hits().len(), 2);
    assert_ne!(
        report.ring_hits()[0].layer_root(),
        report.ring_hits()[1].layer_root()
    );

    // Assigning a distinct secondary seat (SeatId(1)) tracks both seats without inflating PRIMARY.
    assert!(
        ui.tree
            .set_focus_for_seat(ui.root(), SeatId(1), overlay_btn)
    );
    ui.pump(Duration::ZERO).unwrap();
    let multi_seat = oracle.inspect_with_high_contrast(&ui, false);
    assert_eq!(multi_seat.focused(), Some(base_btn));
    assert_eq!(multi_seat.focused_nodes().len(), 1);
    assert_eq!(multi_seat.seat_focuses().len(), 2);
    assert!(multi_seat.is_clean());
}

#[test]
fn interactive_story_sweep_exercises_controls_and_catches_faults_overlaps_and_contrast() {
    const CLEAN: &str = r##"@fret(1)
export component Scene() {
    state count: Int = 0
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #141416) {
        button(key: "inc", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Increment") {
            on click => set count = count + 1
            text("Increment", color: #FAFAFA)
        }
        button(key: "reset", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Reset") {
            on click => set count = 0
            text("Reset", color: #FAFAFA)
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(CLEAN).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();

    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        report.is_clean(),
        "clean scene should pass sweep, got {:?}",
        report.defects()
    );
    assert!(report.steps_executed() >= 2);
    assert_eq!(report.inventory().succeeded_count(), 2);
    assert_eq!(report.final_wake(), fret_core::WakeDemand::Parked);

    // Runtime evaluation fault (animation delay division by zero) is caught.
    const FAULTY: &str = r##"@fret(1)
keyframes pulse {
    from { opacity: 0.5 }
    to { opacity: 1.0 }
}
export component Scene() {
    state divisor: Int = 2
    col(w: 100%, h: 100%, bg: #141416) {
        button(key: "btn", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Trigger") {
            on click => set divisor = 0
            text("Trigger", color: #FAFAFA)
        }
        frame(w: 80dp, h: 20dp, bg: #3B82F6) {
            @animation(
                frames: pulse,
                duration: 100ms,
                delay: (10 / divisor) * 1ms,
                track: "fault.anim",
                curve: .linear,
            )
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(FAULTY).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let fault_report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        fault_report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::EvaluationFault { .. })),
        "expected evaluation fault defect, got {:?}",
        fault_report.defects()
    );

    // Post-interaction WCAG text contrast regression is caught after clicking toggle.
    const LOW_CONTRAST_ON_CLICK: &str = r##"@fret(1)
export component Scene() {
    state broken: Bool = false
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #18181B) {
        button(key: "toggle", w: 140dp, h: 32dp, bg: #27272A, a11y_label: "Break Contrast") {
            on click => set broken = true
            text("Break Contrast", color: #FAFAFA)
        }
        frame(w: 180dp, h: 36dp, bg: #27272A, pad: 8dp) {
            text("Status label", key: "status_txt", color: broken ? #38383D : #FAFAFA)
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(LOW_CONTRAST_ON_CLICK).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let contrast_report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        contrast_report.defects().iter().any(|d| matches!(
            d.kind(),
            SweepDefectKind::LowTextContrast { violation } if violation.text() == "Status label"
        )),
        "expected post-interaction LowTextContrast defect, got {:?}",
        contrast_report.defects()
    );
}

#[test]
fn sweep_never_swallows_hook_panics_during_tab_escape_or_settle_failures() {
    // 1. Panic inside host hook during Tab hop MUST be recorded as ControllerPanic.
    const SIMPLE_BTN: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        button(key: "btn", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Click") {
            text("Click", color: #FAFAFA)
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(SIMPLE_BTN).unwrap(),
        "Scene",
        (280.0, 140.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();

    let mut calls = 0usize;
    let report =
        InteractiveStorySweep::new(StorySweepConfig::default()).sweep_with_hook(&mut ui, |_, _| {
            calls += 1;
            if calls == 2 {
                panic!("injected hook panic on Tab hop");
            }
        });
    assert!(
        report.defects().iter().any(|d| matches!(
            d.kind(),
            SweepDefectKind::ControllerPanic { message } if message.contains("Tab hop")
        )),
        "Tab hook panic must not be swallowed, got {:?}",
        report.defects()
    );

    // 2. Panic inside host hook during Escape dismiss MUST be recorded as ControllerPanic.
    const POPOVER_BTN: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        popover(key: "pop") {
            button(key: "open-btn", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Open") @wire(headless::Popover::Trigger) as part trigger {
                text("Open", color: #FAFAFA)
            }
            frame(key: "pop_panel", w: 140dp, h: 60dp, bg: #27272A) @wire(headless::Popover::Content) as part content {
                text("Pop", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(POPOVER_BTN).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let mut hook_calls = 0usize;
    let report =
        InteractiveStorySweep::new(StorySweepConfig::default()).sweep_with_hook(&mut ui, |_, _| {
            hook_calls += 1;
            // Call 1 = click open-btn, Call 2 = Tab inside overlay, Call 3 = Escape dismiss.
            if hook_calls == 3 {
                panic!("injected hook panic on Escape dismiss");
            }
        });
    assert!(
        report.defects().iter().any(|d| matches!(
            d.kind(),
            SweepDefectKind::ControllerPanic { message } if message.contains("Escape dismiss")
        )),
        "Escape hook panic must not be swallowed, got {:?}",
        report.defects()
    );

    // 3. Unsettled infinite animation without continuous wake exemption MUST emit SettleFailure.
    const INFINITE_ANIM: &str = r##"@fret(1)
keyframes spin {
    from { opacity: 0.5 }
    to { opacity: 1.0 }
}
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        frame(w: 40dp, h: 40dp, bg: #3B82F6) {
            @animation(
                frames: spin,
                duration: 200ms,
                iterations: .infinite,
                track: "infinite.spin",
                curve: .linear,
            )
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(INFINITE_ANIM).unwrap(),
        "Scene",
        (240.0, 140.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();
    let mut cfg = StorySweepConfig::default();
    cfg.max_settle_frames = 10;
    let report = InteractiveStorySweep::new(cfg).sweep(&mut ui);
    assert!(
        report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SettleFailure { .. })),
        "unsettled animation without exemption must emit SettleFailure, got {:?}",
        report.defects()
    );
}

#[test]
fn sweep_tracks_delayed_overlay_mount_and_non_converging_lifecycle() {
    // 1. Delayed overlay mount occurring after a 16ms tick is caught and temporally audited.
    const DELAYED_MOUNT: &str = r##"@fret(1)
extern readonly open_delayed: Bool
keyframes fade_in {
    from { opacity: 0.2 }
    to { opacity: 1.0 }
}
action arm_delayed()
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        popover(key: "delayed_pop", open: open_delayed) {
            button(key: "trigger", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Trigger") @wire(headless::Popover::Trigger) as part trigger {
                on click => emit arm_delayed()
                text("Trigger", color: #FAFAFA)
            }
            frame(key: "delayed_panel", w: 160dp, h: 80dp, bg: #27272A) @wire(headless::Popover::Content) as part content {
                @animation(
                    frames: fade_in,
                    duration: 120ms,
                    track: "delayed.enter",
                    curve: .linear,
                    phase: .enter,
                )
                text("Delayed", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut store = DataStore::new();
    let open_delayed = store.path("open_delayed");
    assert!(store.set(open_delayed, false.into()));
    let mut ui = FretTester::mount_with_store(
        parse_blueprint(DELAYED_MOUNT).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
        store,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();

    // Hook sets `open_delayed = true` AFTER the initial t=0ms frame is already flushed, so the
    // overlay only materializes on the 16ms probe tick.
    let mut armed = false;
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep_with_hook(
        &mut ui,
        |ui, output| {
            if !armed && !output.actions.is_empty() {
                armed = true;
                ui.pump(Duration::ZERO).unwrap();
                assert!(ui.store.set(open_delayed, true.into()));
            }
        },
    );
    assert!(
        report.defects().iter().any(|d| matches!(
            d.kind(),
            SweepDefectKind::TranslucentOverlayEnter { key, .. }
                if key.as_deref() == Some("delayed_panel")
        )),
        "delayed 16ms translucent overlay mount must be caught, got {:?}",
        report.defects()
    );

    // 2. Non-converging overlay emits both OverlayLifecycleViolation and SettleFailure.
    const NON_CONVERGING_OVERLAY: &str = r##"@fret(1)
keyframes endless {
    from { transform: { y: -2dp } }
    to { transform: { y: 2dp } }
}
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        popover(key: "endless_pop") {
            button(key: "open", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Open") @wire(headless::Popover::Trigger) as part trigger {
                text("Open", color: #FAFAFA)
            }
            frame(key: "endless_panel", w: 160dp, h: 80dp, bg: #27272A) @wire(headless::Popover::Content) as part content {
                @animation(
                    frames: endless,
                    duration: 120ms,
                    iterations: .infinite,
                    track: "endless.anim",
                    curve: .linear,
                )
                text("Never settles", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(NON_CONVERGING_OVERLAY).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();
    let mut cfg = StorySweepConfig::default();
    cfg.max_settle_frames = 10;
    let report = InteractiveStorySweep::new(cfg).sweep(&mut ui);
    assert!(
        report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::OverlayLifecycleViolation { .. })),
        "non-converging overlay must emit OverlayLifecycleViolation, got {:?}",
        report.defects()
    );
    assert!(
        report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SettleFailure { .. })),
        "non-converging overlay must also emit SettleFailure, got {:?}",
        report.defects()
    );

    // 3. Premature vanish: overlay opens at t=0ms and closes itself at t=16ms mid-schedule.
    const PREMATURE_VANISH: &str = r##"@fret(1)
keyframes quick_pulse {
    from { transform: { y: -2dp } }
    to { transform: { y: 0dp } }
}
export component Scene() {
    state open: Bool = false
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        popover(key: "vanish_pop", open: open) {
            button(key: "open_vanish", w: 120dp, h: 32dp, bg: #27272A, a11y_label: "Flash") @wire(headless::Popover::Trigger) as part trigger {
                on click => set open = true
                text("Flash", color: #FAFAFA)
            }
            frame(key: "vanish_panel", w: 160dp, h: 80dp, bg: #27272A) @wire(headless::Popover::Content) as part content {
                @animation(
                    frames: quick_pulse,
                    duration: 16ms,
                    track: "vanish.pulse",
                    curve: .linear,
                    phase: .enter,
                )
                on animation_end => set open = false
                text("Vanishes early", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(PREMATURE_VANISH).unwrap(),
        "Scene",
        (320.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        report.defects().iter().any(|d| matches!(
            d.kind(),
            SweepDefectKind::OverlayLifecycleViolation { phase, .. } if phase.starts_with("t=")
        )),
        "overlay vanishing mid-schedule must emit OverlayLifecycleViolation, got {:?}",
        report.defects()
    );
}

#[test]
fn sweep_clipped_overlap_catches_stack_and_absolute_peers_and_allows_clipped_nested_and_accessory()
{
    // 1. Two overlapping in-flow buttons MUST fail.
    const INFLOW_OVERLAP: &str = r##"@fret(1)
export component Scene() {
    row(w: 200dp, h: 60dp, bg: #141416) {
        button(key: "a", w: 100dp, h: 40dp, bg: #27272A, a11y_label: "First") { text("First", color: #FAFAFA) }
        button(key: "b", w: 100dp, h: 40dp, margin_start: -60dp, bg: #27272A, a11y_label: "Second") { text("Second", color: #FAFAFA) }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(INFLOW_OVERLAP).unwrap(),
        "Scene",
        (240.0, 120.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SiblingControlOverlap { .. })),
        "in-flow overlap must fail"
    );

    // 2. Two equal-sized peer buttons colliding in a Stack MUST fail.
    const STACK_PEER_OVERLAP: &str = r##"@fret(1)
export component Scene() {
    stack(w: 200dp, h: 80dp, bg: #141416) {
        button(key: "peer-a", w: 120dp, h: 40dp, bg: #27272A, a11y_label: "Peer A") { text("Peer A", color: #FAFAFA) }
        button(key: "peer-b", w: 120dp, h: 40dp, bg: #3F3F46, a11y_label: "Peer B") { text("Peer B", color: #FAFAFA) }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(STACK_PEER_OVERLAP).unwrap(),
        "Scene",
        (240.0, 120.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SiblingControlOverlap { .. })),
        "overlapping peer buttons inside Stack must fail, got {:?}",
        report.defects()
    );

    // 3. Intentional Stack full-row backdrop + small hittable accessory button MUST pass.
    const STACK_ACCESSORY: &str = r##"@fret(1)
export component Scene() {
    stack(w: 240dp, h: 48dp, bg: #141416) {
        button(key: "row-bg", w: 240dp, h: 48dp, bg: #27272A, a11y_label: "Open item") {
            text("Item", color: #FAFAFA)
        }
        button(
            key: "row-delete",
            anchor: .top_end,
            offset_x: -8dp,
            offset_y: 8dp,
            w: 28dp,
            h: 28dp,
            bg: #3F3F46,
            a11y_label: "Remove",
        ) {
            text("X", color: #FAFAFA)
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(STACK_ACCESSORY).unwrap(),
        "Scene",
        (280.0, 100.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        !report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SiblingControlOverlap { .. })),
        "intentional full-row Stack backdrop + small accessory must pass, got {:?}",
        report.defects()
    );

    // 4. Two colliding Absolute (anchored) buttons MUST fail.
    const ABSOLUTE_OVERLAP: &str = r##"@fret(1)
export component Scene() {
    col(w: 240dp, h: 120dp, bg: #141416) {
        button(key: "abs-a", w: 100dp, h: 36dp, bg: #27272A, a11y_label: "Abs A") {
            text("Abs A", color: #FAFAFA)
        }
        button(key: "abs-b", w: 100dp, h: 36dp, bg: #3F3F46, a11y_label: "Abs B") {
            text("Abs B", color: #FAFAFA)
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(ABSOLUTE_OVERLAP).unwrap(),
        "Scene",
        (280.0, 160.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    for (key, left, top) in [("abs-a", 20.0, 20.0), ("abs-b", 40.0, 24.0)] {
        let id = ui.tree.find_by_key(ui.root(), key).unwrap();
        let mut style = ui.tree.style(id).unwrap();
        style.position = fret_core::layout::Position::Absolute;
        style.inset.left = Some(fret_core::layout::Length::Px(left));
        style.inset.top = fret_core::layout::Length::Px(top);
        ui.tree.node_mut(id).unwrap().set_style(style).unwrap();
    }
    ui.pump(Duration::ZERO).unwrap();
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SiblingControlOverlap { .. })),
        "colliding Absolute buttons must fail, got {:?}",
        report.defects()
    );

    // 5. Overflow-clipped button whose unclipped bounds extend past its clip box into a sibling
    //    must NOT false-alarm when clipped visible rects are disjoint.
    const CLIPPED_DISJOINT: &str = r##"@fret(1)
export component Scene() {
    row(w: 260dp, h: 80dp, bg: #141416) {
        frame(w: 100dp, h: 60dp, overflow: .clip) {
            button(key: "wide-clipped", w: 180dp, h: 40dp, bg: #27272A, a11y_label: "Wide") {
                text("Wide", color: #FAFAFA)
            }
        }
        button(key: "neighbor", w: 100dp, h: 40dp, bg: #27272A, a11y_label: "Neighbor") {
            text("Neighbor", color: #FAFAFA)
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(CLIPPED_DISJOINT).unwrap(),
        "Scene",
        (300.0, 120.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        !report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SiblingControlOverlap { .. })),
        "overflow-clipped non-overlapping visible rects must not false-alarm, got {:?}",
        report.defects()
    );

    // 6. Nested wrapper (button inside a clickable parent button/row) MUST pass.
    const NESTED_WRAPPER: &str = r##"@fret(1)
export component Scene() {
    col(w: 240dp, h: 80dp, bg: #141416) {
        button(key: "outer", w: 200dp, h: 48dp, bg: #27272A, a11y_label: "Outer") {
            button(key: "inner", w: 60dp, h: 28dp, bg: #3F3F46, a11y_label: "Inner") {
                text("Inner", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(NESTED_WRAPPER).unwrap(),
        "Scene",
        (280.0, 120.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        !report
            .defects()
            .iter()
            .any(|d| matches!(d.kind(), SweepDefectKind::SiblingControlOverlap { .. })),
        "nested ancestor/descendant controls must not false-alarm, got {:?}",
        report.defects()
    );
}

#[test]
fn sweep_inventory_exercises_splitter_scrollview_and_popover_interior() {
    const RICH_CONTROLS: &str = r##"@fret(1)
export component Scene() {
    state inner_clicks: Int = 0
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #141416) {
        popover(key: "menu_pop") {
            button(key: "open_trigger", w: 140dp, h: 32dp, bg: #27272A, a11y_label: "Open Menu") @wire(headless::Popover::Trigger) as part trigger {
                text("Open Menu", color: #FAFAFA)
            }
            col(key: "menu_panel", w: 180dp, h: 80dp, pad: 8dp, bg: #27272A) @wire(headless::Popover::Content) as part content {
                button(key: "inside_action", w: 140dp, h: 32dp, bg: #3F3F46, a11y_label: "Inside Action") {
                    on click => set inner_clicks = inner_clicks + 1
                    text("Inside Action", color: #FAFAFA)
                }
            }
        }
        frame(key: "pane_splitter", role: .splitter, w: 12dp, h: 48dp, bg: #3F3F46, a11y_label: "Resize pane")
        col(key: "scroll_box", role: .scroll_view, w: 220dp, h: 80dp, overflow_y: .scroll, bg: #18181B) {
            frame(w: 200dp, h: 240dp, bg: #27272A) {
                text("Tall scroll body", color: #FAFAFA)
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(RICH_CONTROLS).unwrap(),
        "Scene",
        (360.0, 300.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.pump(Duration::ZERO).unwrap();

    let report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        report.is_clean(),
        "rich control scene should pass sweep, got {:?}",
        report.defects()
    );
    assert!(
        report.inventory().by_role().contains_key("Splitter"),
        "Splitter role must be exercised, got {:?}",
        report.inventory().by_role()
    );
    assert!(
        report.inventory().by_role().contains_key("ScrollView"),
        "ScrollView role must be exercised, got {:?}",
        report.inventory().by_role()
    );
    assert!(
        report
            .controls_exercised()
            .iter()
            .any(|desc| desc.contains("Inside Action")),
        "Popover interior control must be exercised before Escape dismiss, got {:?}",
        report.controls_exercised()
    );
}

#[cfg(feature = "allocations")]
#[test]
fn allocation_gate_measures_warmed_pump_and_catches_intentional_allocation() {
    use fret_test::{
        measure_warmed_interaction_allocations, measure_warmed_paint_allocations,
        measure_warmed_pump_allocations,
    };

    const STATIC_SCENE: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, bg: #141416) {
        text("Steady frame", w: 100% - 12px, visible_chars: null, color: #FAFAFA)
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(STATIC_SCENE).unwrap(),
        "Scene",
        (240.0, 120.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();

    let paint_allocs = measure_warmed_paint_allocations(&mut ui, 6);
    assert_eq!(paint_allocs, 0, "warmed paint should allocate 0 times");

    let pump_allocs = measure_warmed_pump_allocations(&mut ui, 3, 6).unwrap();
    assert_eq!(pump_allocs, 0, "warmed steady pump should allocate 0 times");
    let mount = ui.mounted().unwrap().mounted_bundle().unwrap();
    assert!(
        mount.lower_faults().is_empty(),
        "{:?}",
        mount.lower_faults()
    );

    // Sensitivity negative test: intentional allocation inside a measured step MUST be caught.
    let leaked = measure_warmed_interaction_allocations(
        &mut ui,
        |ui| ui.pump(Duration::from_millis(16)).map(|_| ()),
        |ui| {
            let intentional = vec![0xA5u8; 256];
            std::hint::black_box(&intentional);
            ui.pump(Duration::from_millis(16)).map(|_| ())
        },
    )
    .unwrap();
    assert!(
        leaked > 0,
        "allocation gate must catch intentional heap allocation during measured step"
    );
}

#[test]
fn zero_spurious_scroll_and_flush_clip_oracles_verify_adaptive_overlays_across_fractional_dpi() {
    use fret_test::{ZeroFlushClipOracle, ZeroSpuriousScrollOracle};

    // Adaptive uncapped container wrapping a scroll_view with flush bordered badge at fractional DPI.
    const ADAPTIVE_POPOVER: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, bg: #141416) {
        col(
            key: "adaptive_card",
            w: 336dp,
            h: clamp(0dp, .fit, 480dp),
            bg: #1E1E22,
            radius: 8dp,
            border: { width: 1px, color: #3F3F46 },
        ) {
            scroll_view(
                key: "adaptive_sv",
                w: 100%,
                h: clamp(0dp, .fit, 1fr),
                pad: 16dp,
                gap: 8dp,
                axis: .y,
                overscroll: .contain,
            ) {
                col(w: 100%, h: .fit, gap: 8dp) {
                    frame(w: 100%, h: 120dp, bg: #27272A, radius: 6dp) {
                        text("Header section", color: #FAFAFA)
                    }
                    frame(
                        key: "footer_badge",
                        w: 100%,
                        h: 22.8dp,
                        bg: #27272A,
                        border: { width: 1px, color: #71717A },
                        radius: 4dp,
                    ) {
                        text("0 B target", color: #FAFAFA)
                    }
                }
            }
        }
    }
}
"##;

    let mut ui = FretTester::mount(
        parse_blueprint(ADAPTIVE_POPOVER).unwrap(),
        "Scene",
        (480.0, 560.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.set_screen_overlay(true);
    ui.pump(Duration::ZERO).unwrap();

    let scroll_report = ZeroSpuriousScrollOracle::new().assert_clean(&mut ui);
    assert!(
        scroll_report.scroll_views_checked() >= 3,
        "expected adaptive_sv to be checked across all 3 scales, got {scroll_report:?}"
    );
    let clip_report = ZeroFlushClipOracle::new().assert_clean(&mut ui);
    assert!(
        clip_report.scroll_views_checked() >= 3 && clip_report.children_checked() >= 3,
        "expected flush clip oracle to inspect adaptive_sv and children across 3 scales, got {clip_report:?}"
    );

    // Flush pad: 0 scroll_view at fractional Y offset + 1-ULP child layout height must ALSO pass!
    const FLUSH_NO_PAD: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad_top: 16.6dp, pad_x: 16dp, bg: #141416) {
        col(key: "flush_card", w: 304dp, h: clamp(0dp, .fit, 480dp), bg: #1E1E22) {
            scroll_view(
                key: "flush_sv",
                w: 100%,
                h: clamp(0dp, .fit, 1fr),
                axis: .y,
                overscroll: .contain,
            ) {
                col(w: 100%, h: .fit) {
                    frame(w: 100%, h: 285.80002dp, bg: #27272A) {}
                    frame(
                        key: "flush_badge",
                        w: 100%,
                        h: 22.8dp,
                        bg: #3F3F46,
                        border: { width: 1px, color: #E4E4E7 },
                    ) {}
                }
            }
        }
    }
}
"##;

    let mut ui = FretTester::mount(
        parse_blueprint(FLUSH_NO_PAD).unwrap(),
        "Scene",
        (480.0, 560.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.tree.set_reduced_motion(false);
    ui.set_screen_overlay(true);
    ui.pump(Duration::ZERO).unwrap();

    ZeroSpuriousScrollOracle::new().assert_clean(&mut ui);
    ZeroFlushClipOracle::new().assert_clean(&mut ui);

    // Negative sensitivity test: an uncapped adaptive scroll_view whose explicit scroll content
    // extent injects spurious overflow MUST be caught by ZeroSpuriousScrollOracle!
    let sv = ui.tree.find_by_key(ui.root(), "flush_sv").unwrap();
    ui.tree
        .node_mut(sv)
        .unwrap()
        .set_scroll_content_extent([0.0, 340.0])
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let bad_scroll = ZeroSpuriousScrollOracle::new()
        .with_scales(vec![1.25])
        .inspect(&mut ui)
        .unwrap();
    assert!(
        !bad_scroll.is_clean(),
        "ZeroSpuriousScrollOracle must catch spurious scroll range on uncapped adaptive container"
    );
    assert_eq!(bad_scroll.violations().len(), 1);
    assert!(
        bad_scroll.violations()[0]
            .target_identity()
            .starts_with("flush_card(")
            && bad_scroll.violations()[0]
                .target_identity()
                .ends_with(":y@1.25x"),
        "unexpected identity: {}",
        bad_scroll.violations()[0].target_identity()
    );
}

#[test]
fn zero_spurious_scroll_skips_parent_sibling_and_horizontal_shrink_constrained_containers() {
    use fret_test::ZeroSpuriousScrollOracle;

    // 1) Parent-constrained: max_height 480dp inside a fixed 240dp parent legitimately scrolls.
    const PARENT_CONSTRAINED: &str = r##"@fret(1)
export component Scene() {
    col(w: 300dp, h: 240dp, bg: #141416) {
        scroll_view(key: "sv", w: 100%, h: clamp(0dp, .fit, 480dp), axis: .y) {
            frame(w: 100%, h: 360dp, bg: #27272A) {}
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(PARENT_CONSTRAINED).unwrap(),
        "Scene",
        (400.0, 400.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = ZeroSpuriousScrollOracle::new().assert_clean(&mut ui);
    assert_eq!(report.candidates(), 0);

    // 2) Sibling-occupied: fixed 240dp parent holds an 80dp header + 160dp adaptive scroll_view.
    const SIBLING_OCCUPIED: &str = r##"@fret(1)
export component Scene() {
    col(w: 300dp, h: 240dp, bg: #141416) {
        frame(w: 100%, h: 80dp, bg: #1E1E22) {}
        scroll_view(key: "sv", w: 100%, h: clamp(0dp, .fit, 480dp), axis: .y) {
            frame(w: 100%, h: 360dp, bg: #27272A) {}
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(SIBLING_OCCUPIED).unwrap(),
        "Scene",
        (400.0, 400.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = ZeroSpuriousScrollOracle::new().assert_clean(&mut ui);
    assert_eq!(report.candidates(), 0);

    // 3) Horizontal shrink: fixed 240dp row holds a 120dp sibling + 120dp horizontal scroll_view.
    const HORIZONTAL_SHRINK: &str = r##"@fret(1)
export component Scene() {
    row(w: 240dp, h: 120dp, bg: #141416) {
        frame(w: 120dp, h: 100%, bg: #1E1E22) {}
        scroll_view(key: "sv", w: clamp(0dp, .fit, 480dp), h: 100%, axis: .x) {
            frame(w: 300dp, h: 100%, bg: #27272A) {}
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(HORIZONTAL_SHRINK).unwrap(),
        "Scene",
        (400.0, 200.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = ZeroSpuriousScrollOracle::new().assert_clean(&mut ui);
    assert_eq!(report.candidates(), 0);
}

#[test]
fn zero_spurious_scroll_probes_occluded_center_trackpad_and_restores_all_scroll_nodes() {
    use fret_test::ZeroSpuriousScrollOracle;

    // Center of scroll_view is occluded by an opaque sibling overlay badge, while side points are
    // unobstructed; an outer scrollable ancestor starts scrolled to y = 40dp and must not drift.
    const OCCLUDED_CENTER: &str = r##"@fret(1)
export component Scene() {
    scroll_view(key: "outer_sv", w: 360dp, h: 260dp, axis: .y) {
        col(w: 100%, h: 600dp, pad: 12dp, bg: #141416) {
            stack(key: "adaptive_card", w: 280dp, h: clamp(0dp, .fit, 400dp), bg: #1E1E22) {
                scroll_view(key: "inner_sv", w: 100%, h: clamp(0dp, .fit, 1fr), axis: .y) {
                    frame(w: 100%, h: 120dp, bg: #27272A) {}
                }
                frame(
                    key: "center_blocker",
                    align_x: .center,
                    align_y: .center,
                    w: 80dp,
                    h: 60dp,
                    bg: #3F3F46,
                    hit: .opaque,
                ) {}
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(OCCLUDED_CENTER).unwrap(),
        "Scene",
        (400.0, 320.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let outer = ui.tree.find_by_key(ui.root(), "outer_sv").unwrap();
    assert!(ui.tree.set_scroll_offset(outer, [0.0, 40.0]));
    ui.pump(Duration::ZERO).unwrap();

    let report = ZeroSpuriousScrollOracle::new()
        .with_scales(vec![1.0, 1.25])
        .assert_clean(&mut ui);
    assert_eq!(report.candidates(), 2);
    assert_eq!(report.probed(), 2);
    assert_eq!(report.skipped(), 0);
    assert!(
        (ui.tree.scroll_offset(outer)[1] - 40.0).abs() < 1e-3,
        "outer scroll node must be restored cleanly after probe, got {:?}",
        ui.tree.scroll_offset(outer)
    );

    // Fully occluded scroll_view increments `skipped` (not `probed`).
    const FULLY_OCCLUDED: &str = r##"@fret(1)
export component Scene() {
    col(w: 360dp, h: 360dp, pad: 12dp, bg: #141416) {
        stack(key: "card", w: 200dp, h: clamp(0dp, .fit, 300dp), bg: #1E1E22) {
            scroll_view(key: "hidden_sv", w: 100%, h: clamp(0dp, .fit, 1fr), axis: .y) {
                frame(w: 100%, h: 80dp, bg: #27272A) {}
            }
            frame(
                w: 100%,
                h: 100%,
                bg: #3F3F46,
                hit: .opaque,
            ) {}
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(FULLY_OCCLUDED).unwrap(),
        "Scene",
        (360.0, 360.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let occluded = ZeroSpuriousScrollOracle::new()
        .with_scales(vec![1.25])
        .assert_clean(&mut ui);
    assert_eq!(occluded.candidates(), 1);
    assert_eq!(occluded.probed(), 0);
    assert_eq!(occluded.skipped(), 1);
}

#[test]
fn zero_flush_clip_tracks_axes_independently_across_single_axis_scroll_rtl_and_nested_clips() {
    use fret_core::layout::Direction;
    use fret_test::ZeroFlushClipOracle;

    // 1) Dual-axis scroll_view actively scrolling on Y (limit[1] > 0) while X fits (limit[0] == 0):
    //    must still inspect X across LTR and RTL.
    const DUAL_AXIS_ONE_SCROLLING: &str = r##"@fret(1)
export component Scene() {
    col(w: 360dp, h: 360dp, pad: 12dp, bg: #141416) {
        scroll_view(key: "dual_sv", w: 200dp, h: 120dp, axis: .both) {
            col(w: 100%, h: 280dp, bg: #27272A) {
                frame(
                    key: "row_card",
                    w: 100%,
                    h: 40dp,
                    bg: #3F3F46,
                    border: { width: 1px, color: #E4E4E7 },
                ) {}
            }
        }
    }
}
"##;
    for dir in [Direction::Ltr, Direction::Rtl] {
        let mut ui = FretTester::mount(
            parse_blueprint(DUAL_AXIS_ONE_SCROLLING).unwrap(),
            "Scene",
            (360.0, 360.0),
            fret_base::CONTROL_TAGS,
        )
        .unwrap();
        ui.store
            .set_system_locale(Some(if dir == Direction::Rtl { "ar" } else { "en" }), dir);
        ui.pump(Duration::ZERO).unwrap();
        let sv = ui.tree.find_by_key(ui.root(), "dual_sv").unwrap();
        assert_eq!(ui.tree.scroll_limit(sv)[0], 0.0);
        assert!(ui.tree.scroll_limit(sv)[1] > 0.0);
        let report = ZeroFlushClipOracle::new().assert_clean(&mut ui);
        assert!(
            report.scroll_views_checked() >= 3 && report.children_checked() >= 3,
            "dir={dir:?}: non-scrolling X axis must still be audited when Y scrolls, got {report:?}"
        );
    }

    // 2) Intermediate single-axis horizontal clip (`overflow_x: .clip`) inside a vertical
    //    scroll_view must NOT blind vertical checking of descendants inside that wrapper.
    const NESTED_SINGLE_AXIS_CLIP: &str = r##"@fret(1)
export component Scene() {
    col(w: 360dp, h: 360dp, pad: 12dp, bg: #141416) {
        scroll_view(key: "outer_y_sv", w: 220dp, h: clamp(0dp, .fit, 300dp), axis: .y) {
            col(key: "x_clip_wrapper", w: 100%, h: .fit, overflow_x: .clip) {
                frame(
                    key: "deep_badge",
                    w: 100%,
                    h: 32dp,
                    bg: #3F3F46,
                    border: { width: 1px, color: #E4E4E7 },
                ) {}
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(NESTED_SINGLE_AXIS_CLIP).unwrap(),
        "Scene",
        (360.0, 360.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let report = ZeroFlushClipOracle::new()
        .with_scales(vec![1.25])
        .assert_clean(&mut ui);
    assert_eq!(report.scroll_views_checked(), 1);
    assert!(
        report.children_checked() >= 1,
        "descendant inside overflow_x: .clip wrapper must still be checked on Y axis, got {report:?}"
    );
}

#[test]
fn interactive_sweep_runs_multiscale_on_nested_overlays_and_separates_same_keyed_defects() {
    // 1) Nested overlay opened from inside an outer overlay with 0.375dp overflow:
    //    at 1.0x (deadzone 0.5dp) limit is 0.0; only multi-scale probing at 1.5x (deadzone 0.333dp)
    //    catches the spurious scroll inside the nested overlay.
    const NESTED_OVERLAY: &str = r##"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, bg: #141416) {
        popover(key: "outer_pop") {
            button(key: "open_outer", w: 140dp, h: 32dp, bg: #27272A, a11y_label: "Open Outer") @wire(headless::Popover::Trigger) as part trigger {
                text("Open Outer", color: #FAFAFA)
            }
            col(key: "outer_panel", w: 220dp, h: 120dp, pad: 12dp, bg: #1E1E22) @wire(headless::Popover::Content) as part content {
                popover(key: "inner_pop") {
                    button(key: "open_inner", w: 140dp, h: 32dp, bg: #3F3F46, a11y_label: "Open Inner") @wire(headless::Popover::Trigger) as part trigger {
                        text("Open Inner", color: #FAFAFA)
                    }
                    col(key: "inner_panel", w: 200dp, h: clamp(0dp, .fit, 320dp), pad: 8dp, bg: #27272A) @wire(headless::Popover::Content) as part content {
                        scroll_view(key: "inner_sv", w: 100%, h: clamp(0dp, .fit, 1fr), axis: .y) {
                            frame(w: 100%, h: 60dp, bg: #3F3F46) {
                                text("Nested", color: #FAFAFA)
                            }
                        }
                    }
                }
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(NESTED_OVERLAY).unwrap(),
        "Scene",
        (480.0, 420.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();

    // Inject a 0.375dp overflow on inner_sv as soon as inner_sv mounts (invisible at 1.0x, caught at 1.5x).
    let mut injected = false;
    let mut cfg = StorySweepConfig::default();
    cfg.check_text_contrast = false;
    let report = InteractiveStorySweep::new(cfg).sweep_with_hook(&mut ui, |ui, _| {
        if !injected && let Some(sv) = ui.tree.find_by_key(ui.root(), "inner_sv") {
            let _ = ui
                .tree
                .node_mut(sv)
                .unwrap()
                .set_scroll_content_extent([0.0, 60.375]);
            injected = true;
        }
    });
    assert!(
        injected,
        "sweep must open nested popover and mount inner_sv"
    );
    assert!(
        report.defects().iter().any(|d| matches!(
            d.kind(),
            SweepDefectKind::SpuriousScroll { violation }
                if violation.scroll_key() == Some("inner_sv")
                    && (violation.scale_factor() - 1.5).abs() < 1e-3
        )),
        "nested overlay must be audited across fractional scales including 1.5x, got {:?}",
        report.defects()
    );

    // 2) Two sibling widgets sharing identical component keys must emit 2 distinct defects
    //    rather than collapsing into one deduplicated entry.
    const DUPLICATE_KEYS: &str = r##"@fret(1)
export component Scene() {
    row(w: 100%, h: 100%, pad: 12dp, gap: 12dp, align_y: .start, bg: #141416) {
        col(key: "dup_card", w: 180dp, h: clamp(0dp, .fit, 300dp), bg: #1E1E22) {
            scroll_view(key: "dup_sv", w: 100%, h: clamp(0dp, .fit, 1fr), axis: .y) {
                frame(w: 100%, h: 80dp, bg: #27272A) {}
            }
        }
        col(key: "dup_card", w: 180dp, h: clamp(0dp, .fit, 300dp), bg: #1E1E22) {
            scroll_view(key: "dup_sv", w: 100%, h: clamp(0dp, .fit, 1fr), axis: .y) {
                frame(w: 100%, h: 80dp, bg: #27272A) {}
            }
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(DUPLICATE_KEYS).unwrap(),
        "Scene",
        (420.0, 360.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let dup_svs: Vec<_> = ui
        .tree
        .node_ids()
        .filter(|&n| ui.tree.key(n) == Some("dup_sv"))
        .collect();
    assert_eq!(dup_svs.len(), 2);
    for sv in dup_svs {
        ui.tree
            .node_mut(sv)
            .unwrap()
            .set_scroll_content_extent([0.0, 120.0])
            .unwrap();
    }
    ui.set_scale_factor(1.25).unwrap();
    ui.pump(Duration::ZERO).unwrap();

    let mut cfg = StorySweepConfig::default();
    cfg.check_text_contrast = false;
    cfg.scroll_clip_scales = vec![1.25];
    let report = InteractiveStorySweep::new(cfg).sweep(&mut ui);
    let spurious: Vec<_> = report
        .defects()
        .iter()
        .filter_map(|d| match d.kind() {
            SweepDefectKind::SpuriousScroll { violation } => Some(violation),
            _ => None,
        })
        .collect();
    assert_eq!(
        spurious.len(),
        2,
        "two distinct same-keyed widgets must produce 2 separate defects, got {spurious:?}"
    );
    assert_ne!(spurious[0].scroll_path(), spurious[1].scroll_path());
    assert_ne!(spurious[0].target_identity(), spurious[1].target_identity());
}

#[test]
fn multiscale_oracles_restore_surface_and_propagate_scale_errors() {
    use fret_test::{ZeroFlushClipOracle, ZeroSpuriousScrollOracle};

    const SIMPLE: &str = r##"@fret(1)
export component Scene() {
    col(w: 240dp, h: 240dp, bg: #141416) {
        scroll_view(key: "sv", w: 100%, h: clamp(0dp, .fit, 200dp), axis: .y) {
            frame(w: 100%, h: 60dp, bg: #27272A) {}
        }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(SIMPLE).unwrap(),
        "Scene",
        (240.0, 240.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.set_screen_overlay(false);
    ui.set_scale_factor(1.75).unwrap();
    ui.pump(Duration::ZERO).unwrap();

    let scroll_err = ZeroSpuriousScrollOracle::new()
        .with_scales(vec![1.25, 0.0])
        .inspect(&mut ui)
        .unwrap_err();
    assert!(scroll_err.contains("scale=0"));
    assert_eq!(ui.scale_factor(), 1.75);
    assert!(!ui.screen_overlay());

    let clip_err = ZeroFlushClipOracle::new()
        .with_scales(vec![1.25, f32::NAN])
        .inspect(&mut ui)
        .unwrap_err();
    assert!(clip_err.contains("scale=NaN"));
    assert_eq!(ui.scale_factor(), 1.75);
    assert!(!ui.screen_overlay());
}
