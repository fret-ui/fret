use std::time::Duration;

use fret_core::PseudoState;
use fret_data::{DataStore, parse_blueprint};
use fret_test::{
    DEFAULT_TEMPORAL_SAMPLES_MS, Finder, FretTester, InteractiveStorySweep, SingleFocusOracle,
    StorySweepConfig, SweepDefectKind, TemporalCraftOracle, assert_atomic_appearance_snap,
    assert_opaque_overlay_enter,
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
    assert!(report.min_opacity >= 0.99);
    assert_eq!(report.samples.len(), DEFAULT_TEMPORAL_SAMPLES_MS.len() + 1);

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
        report.min_opacity < 0.99,
        "expected translucent enter to be caught, got min_opacity={}",
        report.min_opacity
    );
    assert!(!report.violations.is_empty());
}

#[test]
fn temporal_oracle_enforces_atomic_appearance_snap_and_catches_interpolated_theme_switch() {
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
        text("Atomic snap")
    }
}
"##;
    let mut store = DataStore::new();
    let dark = store.path("dark");
    assert!(store.set(dark, false.into()));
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
    let surface = ui.tree.find_by_key(ui.root(), "surface").unwrap();

    let report = assert_atomic_appearance_snap(&mut ui, &[surface], |ui| {
        assert!(ui.store.set(dark, true.into()));
    });
    assert!(report.is_clean());
    assert_eq!(report.max_channel_delta, 0.0);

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
    assert!(report.max_channel_delta > 0.1);
}

#[test]
fn single_focus_oracle_detects_dual_outline_and_inset_focus_rings_but_allows_high_contrast() {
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
    assert_eq!(report.ring_hits.len(), 2);
    let diag = report.format_diagnostics();
    assert!(diag.contains("search-input") && diag.contains("active-row"));

    let hc_report = oracle.assert_unique_with_high_contrast(&ui, true);
    assert!(hc_report.is_clean());
}

#[test]
fn interactive_story_sweep_exercises_controls_and_catches_faults_and_overlaps() {
    const CLEAN: &str = r##"@fret(1)
export component Scene() {
    state count: Int = 0
    col(w: 100%, h: 100%, pad: 12dp, gap: 8dp, bg: #141416) {
        button(key: "inc", w: 120dp, h: 32dp, a11y_label: "Increment") {
            on click => set count = count + 1
            text("Increment")
        }
        button(key: "reset", w: 120dp, h: 32dp, a11y_label: "Reset") {
            on click => set count = 0
            text("Reset")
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
        report.defects
    );
    assert!(report.steps_executed >= 2);
    assert_eq!(report.final_wake, fret_core::WakeDemand::Parked);

    // Verify runtime evaluation faults (animation delay division by zero) are caught by the sweep.
    const FAULTY: &str = r##"@fret(1)
keyframes pulse {
    from { opacity: 0.5 }
    to { opacity: 1.0 }
}
export component Scene() {
    state divisor: Int = 2
    col(w: 100%, h: 100%, bg: #141416) {
        button(key: "btn", w: 120dp, h: 32dp, a11y_label: "Trigger") {
            on click => set divisor = 0
            text("Trigger")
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
            .defects
            .iter()
            .any(|d| matches!(d.kind, SweepDefectKind::EvaluationFault { .. })),
        "expected evaluation fault defect, got {:?} (store faults: {:?})",
        fault_report.defects,
        ui.store.evaluation_faults()
    );

    // Verify severe sibling interactive-control overlap is caught by the sweep.
    const OVERLAP: &str = r##"@fret(1)
export component Scene() {
    row(w: 200dp, h: 60dp, bg: #141416) {
        button(key: "a", w: 100dp, h: 40dp, a11y_label: "First") { text("First") }
        button(key: "b", w: 100dp, h: 40dp, margin_start: -60dp, a11y_label: "Second") { text("Second") }
    }
}
"##;
    let mut ui = FretTester::mount(
        parse_blueprint(OVERLAP).unwrap(),
        "Scene",
        (240.0, 120.0),
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let overlap_report = InteractiveStorySweep::new(StorySweepConfig::default()).sweep(&mut ui);
    assert!(
        overlap_report
            .defects
            .iter()
            .any(|d| matches!(d.kind, SweepDefectKind::SiblingControlOverlap { .. })),
        "expected sibling overlap defect, got {:?}",
        overlap_report.defects
    );
}
