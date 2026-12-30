use super::*;

const SIZE: [u32; 2] = [460, 196];
const SIDEBAR: &str = r#"@fret(1)
import { AppSidebar, AppSidebarItem, AppTokens, light } from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"
extern changed: Bool
const items: List<AppSidebarItem> = [
    { id: 1u64, label: "Overview", icon: $Icons.home },
    { id: 2u64, label: "Project files and shared resources", icon: $Icons.folder_open },
    { id: 3u64, label: "Settings", icon: $Icons.settings },
]
export component Main() {
    row(w: 100vw, h: 100vh) @theme(apply: light) {
        AppSidebar(items: items, active: 1u64, collapsed: changed) {
            col(key: "following", w: 100%, h: 100%, pad: 16dp, bg: $AppTokens.surface.raised) {
                text("Project files", font_weight: 600, color: $AppTokens.text.primary)
            }
        }
    }
}
"#;

const STANDALONE: &str = r#"@fret(1)
import { SidebarProvider, Sidebar, SidebarMenuButton, SidebarTrigger, SidebarInset, light } from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"
extern changed: Bool
export component Main() {
    row(w: 100vw, h: 100vh, bg: #ffffff) @theme(apply: light) {
        SidebarProvider(collapsed: changed) {
            Sidebar(collapsible: .Icon) {
                SidebarMenuButton(label: "Project settings", icon: $Icons.settings, active: true)
                SidebarMenuButton(label: "Design resources", icon: $Icons.folder_open)
            }
            SidebarInset(key: "following", bg: #eceff2, pad: 12dp) {
                SidebarTrigger()
                text("Workspace")
            }
        }
    }
}
"#;

const CHOICES: &str = r#"@fret(1)
import { Checkbox, RadioGroupRoot, RadioGroupItem, Rating, AppTokens, light } from "@fret_ui/app"
extern changed: Bool
export component Main() {
    col(w: 100vw, h: 100vh, pad: 12dp, gap: 6dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Checkbox(checked: changed, label: "Include archived projects")
        RadioGroupRoot::<String>(selected: changed ? "all" : "recent", label: "Projects") {
            RadioGroupItem::<String>(value: "all", label: "All projects")
            RadioGroupItem::<String>(value: "recent", label: "Recently opened")
        }
        Rating(key: "stars", allow_half: true)
    }
}
"#;

const PRESENCE: &str = r#"@fret(1)
import { ActionBar, Alert, Tag, Button, AppTokens, light } from "@fret_ui/app"
extern changed: Bool
export component Main() {
    col(w: 100vw, h: 100vh, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        col(w: 100%, h: 100dp, gap: 8dp) {
            if !changed {
                Alert(key: "notice", title: "Project archived", description: "Restore it from Settings.")
                Tag(key: "tag", label: "Archived")
            }
        }
        if changed {
            ActionBar(key: "bar", transient: true) {
                fill leading { text("1 project selected") }
                fill primary { Button(label: "Restore") }
            }
        }
    }
}
"#;

const INSPECTOR: &str = r#"@fret(1)
import { InspectorSectionRoot, InspectorSectionContent, StudioTokens, studio_dark } from "@fret_ui/studio"
extern changed: Bool
export component Main() {
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.viewport, color: $StudioTokens.text.primary) @theme(apply: studio_dark) {
        InspectorSectionRoot(label: "Transform", expanded: !changed, reveal_duration: 140ms) {
            InspectorSectionContent(key: "section", h: 90dp, pad: 8dp) {
                text("Position")
                text("Rotation")
                text("Scale")
            }
        }
        text("Materials", key: "following")
    }
}
"#;

fn mount(source: &str, reduced_motion: bool, high_contrast: bool) -> FretTester {
    mount_directed(source, Direction::Ltr, reduced_motion, high_contrast)
}

fn mount_directed(
    source: &str,
    direction: Direction,
    reduced_motion: bool,
    high_contrast: bool,
) -> FretTester {
    mount_registry_at_zero(
        if source == INSPECTOR { "studio" } else { "app" },
        "src/craft.fret",
        source,
        SIZE,
        MountEnv {
            direction,
            reduced_motion,
            high_contrast,
        },
        |store| {
            let path = store.path("changed");
            assert!(store.set(path, false.into()));
        },
    )
}

fn change(ui: &mut FretTester, changed: bool) {
    let path = ui.store.path("changed");
    assert!(ui.store.set(path, changed.into()));
    if let Some(id) = ui.tree.find_by_key(ui.root(), "stars") {
        let rect = ui.tree.bounds(id).unwrap();
        let point = if changed {
            [rect.x + rect.width * 0.75, rect.y + rect.height * 0.5]
        } else {
            [0.0, 0.0]
        };
        ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
    }
    pump_frame(ui, Duration::ZERO);
}

fn filmstrips(source: &str, name: &str) {
    filmstrip(source, name, Direction::Ltr);
    filmstrip(source, &format!("{name}-rtl"), Direction::Rtl);
}

fn filmstrip(source: &str, name: &str, direction: Direction) {
    let navigation = matches!(source, SIDEBAR | STANDALONE) || source.contains(".Offcanvas");
    let mut ui = mount_directed(source, direction, false, false);
    assert_parked_zero_alloc(&mut ui, 60, 2, name);
    change(&mut ui, true);
    let frames = capture_filmstrip_with_hooks(
        &mut ui,
        SIZE,
        [0, 32, 64, 128, 128, 592].map(Duration::from_millis),
        &format!("{name}-filmstrip.png"),
        |index, ui| {
            if index == 4 {
                change(ui, false);
                advance_steps(ui, Duration::from_millis(48));
            }
        },
    );
    for (frame, time) in frames
        .iter()
        .zip(["0ms", "32ms", "64ms", "128ms", "reversed", "settled"])
    {
        save_motion_capture(&frame.image, &format!("{name}-{time}.png"));
        if navigation && direction == Direction::Rtl {
            let rows: &[u32] = if source == SIDEBAR { &[22, 62] } else { &[22] };
            for &row in rows {
                let dark = (14..34)
                    .flat_map(|dx| (row - 9..row + 9).map(move |y| (SIZE[0] - dx, y)))
                    .filter(|&(x, y)| frame.image.pixel(x, y).unwrap()[0] < 175)
                    .count();
                assert!(
                    dark > 8,
                    "{name} {time} lost start icon at {row} ({dark} ink pixels)"
                );
            }
        }
    }
    if navigation {
        let key = if source == SIDEBAR {
            "app_sidebar_navigation"
        } else {
            "sidebar"
        };
        assert_eq!(
            ui.tree.bounds(node_by_key(&ui, key)).unwrap().width,
            240.0,
            "{name} failed to reopen"
        );
    }
    let capture = capture_gpu(&ui, SIZE).unwrap();
    eprintln!(
        "{name} {:?} {}",
        capture.adapter.backend, capture.adapter.name
    );
    assert!(
        frames[1].changed_pixels_from_prev > 0
            && frames[2].changed_pixels_from_prev > 0
            && frames[4].changed_pixels_from_prev > 0,
        "{name} pixel deltas {:?}",
        frames.each_ref().map(|f| f.changed_pixels_from_prev)
    );
    assert_parked_zero_alloc(&mut ui, 60, 60, name);
}

#[test]
fn sidebar_reveal() {
    filmstrips(SIDEBAR, "sidebar");
}
#[test]
fn inspector_reveal() {
    filmstrips(INSPECTOR, "inspector");
}
#[test]
fn choice_and_rating_feedback() {
    filmstrips(CHOICES, "checkbox_radio_rating");
}
#[test]
fn inline_presence() {
    filmstrips(PRESENCE, "action_bar_alert_tag");
}

#[test]
fn standalone_rails() {
    filmstrips(STANDALONE, "rail");
    filmstrips(&STANDALONE.replace(".Icon", ".Offcanvas"), "offcanvas");
    let mut fixed = mount(&STANDALONE.replace(".Icon", ".None"), false, false);
    let sidebar = node_by_key(&fixed, "sidebar");
    let bounds = fixed.tree.bounds(sidebar);
    change(&mut fixed, true);
    assert_eq!(fixed.tree.bounds(sidebar), bounds);
    assert_parked_zero_alloc(&mut fixed, 2, 60, "fixed sidebar");
}

#[test]
fn zero_duration_skips_rail_and_label_motion() {
    for source in [
        SIDEBAR,
        STANDALONE,
        &STANDALONE.replace(".Icon", ".Offcanvas"),
    ] {
        let instant = source.replace(
            "collapsed: changed",
            "collapsed: changed, reveal_duration: 0ms",
        );
        let mut ui = mount(&instant, false, false);
        assert_parked_zero_alloc(&mut ui, 60, 1, "initial sidebar");
        for collapsed in [true, false] {
            change(&mut ui, collapsed);
            let x = ui
                .tree
                .paint_bounds(node_by_key(&ui, "following"))
                .unwrap()
                .x;
            let target = if !collapsed {
                240.0
            } else if source.contains(".Offcanvas") {
                0.0
            } else {
                48.0
            };
            assert!((x - target).abs() <= 1.01, "expected {target}, got {x}");
            assert_parked_zero_alloc(&mut ui, 1, 60, "zero duration");
        }
    }
}

#[test]
fn inline_exits_shrink_at_the_same_rate_and_retire_without_input() {
    let run = |step| {
        let mut ui = mount(PRESENCE, false, false);
        let ids = [node_by_key(&ui, "notice"), node_by_key(&ui, "tag")];
        let widths = |ui: &FretTester| ids.map(|id| ui.tree.paint_bounds(id).unwrap().width);
        let mut previous = widths(&ui);
        change(&mut ui, true);
        let mut samples = Vec::new();
        for time in (step..=112).step_by(step as usize) {
            pump_frame(&mut ui, Duration::from_millis(step));
            let current = widths(&ui);
            for (index, id) in ids.into_iter().enumerate() {
                assert!(ui.tree.is_exiting_snapshot(id) && !ui.tree.is_available(id));
                assert!(current[index] < previous[index]);
            }
            if time % 16 == 0 {
                samples.push(current);
            }
            previous = current;
        }
        pump_frame(&mut ui, Duration::from_millis(8));
        assert!(ids.into_iter().all(|id| !ui.tree.is_exiting_snapshot(id)));
        samples
    };
    for (a, b) in run(16)
        .into_iter()
        .flatten()
        .zip(run(8).into_iter().flatten())
    {
        assert!((a - b).abs() < 0.05);
    }
}

fn samples(ui: &FretTester, source: &str) -> Vec<f32> {
    let paint = |id| ui.tree.paint_bounds(id).unwrap();
    let key = |name| node_by_key(ui, name);
    if source == SIDEBAR {
        let nav = key("app_sidebar_navigation");
        let w = ui.tree.local_bounds(nav).unwrap().width;
        let following = ui.tree.bounds(key("following")).unwrap();
        assert!(
            (following.x - w).abs() <= 1.01,
            "sibling {following:?} vs width {w}"
        );
        if w > 48.01 && w < 239.99 {
            let natural = ui.tree.reveal_natural_extent(nav, 0).unwrap();
            assert!((natural - 240.0).abs() < 0.01, "natural width {natural}");
        }
        vec![w]
    } else if source == INSPECTOR {
        vec![ui.tree.bounds(key("following")).unwrap().y]
    } else if source == CHOICES {
        let stars = ui.tree.children(key("stars"));
        vec![
            paint(key("checkbox_glyph")).width,
            paint(key("radio_dot")).width,
            paint(stars[0]).width,
        ]
    } else if source == PRESENCE {
        vec![paint(key("bar")).y]
    } else {
        let sidebar = paint(key("sidebar"));
        let inset = paint(key("following"));
        assert!(
            (sidebar.x + sidebar.width - inset.x).abs() < 0.05,
            "sidebar {sidebar:?} separated from inset {inset:?}"
        );
        vec![inset.x]
    }
}

#[test]
fn cadence_interruption_and_preferences() {
    let offcanvas = STANDALONE.replace(".Icon", ".Offcanvas");
    for (name, source) in [
        ("sidebar", SIDEBAR),
        ("inspector", INSPECTOR),
        ("choices", CHOICES),
        ("presence", PRESENCE),
        ("rail", STANDALONE),
        ("offcanvas", &offcanvas),
    ] {
        let start = |reduced, contrast| {
            let mut ui = mount(source, reduced, contrast);
            assert_parked_zero_alloc(&mut ui, 60, 1, name);
            let exiting =
                (source == PRESENCE).then(|| [node_by_key(&ui, "notice"), node_by_key(&ui, "tag")]);
            change(&mut ui, true);
            if let Some(ids) = exiting {
                for id in ids {
                    assert_eq!(ui.tree.is_exiting_snapshot(id), !reduced && !contrast);
                    assert!(!ui.tree.is_available(id));
                }
            }
            ui
        };
        let mut slow = start(false, false);
        let mut fast = start(false, false);
        let first = samples(&slow, source);
        for tick in 1..=4 {
            pump_frame(&mut slow, Duration::from_millis(16));
            for _ in 0..2 {
                pump_frame(&mut fast, Duration::from_millis(8));
            }
            let a = samples(&slow, source);
            let b = samples(&fast, source);
            eprintln!("{name} tick {tick} {first:?} => {a:?} / {b:?}");
            for ((x, y), initial) in a.iter().zip(b).zip(&first) {
                assert!((x - y).abs() < 0.05, "{name} drift {x} vs {y}");
                assert!((x - initial).abs() > 0.001, "{name} stalled at {initial}");
            }
        }
        let before = samples(&slow, source);
        let bar = (source == PRESENCE).then(|| node_by_key(&slow, "bar"));
        change(&mut slow, false);
        if let Some(bar) = bar {
            assert!(slow.tree.is_exiting_snapshot(bar) && !slow.tree.is_available(bar));
            let y = slow.tree.paint_bounds(bar).unwrap().y;
            assert!(
                (before[0] - y).abs() < 0.05,
                "bar reversal {before:?} => {y}"
            );
            pump_frame(&mut slow, Duration::from_millis(16));
            assert!(slow.tree.paint_bounds(bar).unwrap().y > y);
        } else {
            let after = samples(&slow, source);
            assert!(
                before.iter().zip(&after).all(|(a, b)| (a - b).abs() < 0.05),
                "{name} reversal {before:?} => {after:?}"
            );
        }
        assert_parked_zero_alloc(&mut slow, 60, 60, name);
        assert_parked_zero_alloc(&mut fast, 60, 60, name);
        let end = samples(&fast, source);
        for (reduced, contrast) in [(true, false), (false, true)] {
            let mut instant = start(reduced, contrast);
            let snapped = samples(&instant, source);
            eprintln!("{name} {reduced} {contrast} final {end:?} snap {snapped:?}");
            assert!(
                end.iter().zip(&snapped).all(|(a, b)| (a - b).abs() < 0.05),
                "{name} did not snap"
            );
            assert_parked_zero_alloc(&mut instant, 2, 60, name);
        }
    }
}

#[test]
fn static_footer_and_custom_radio_paint_immediately() {
    let ui = mount(
        r#"@fret(1)
import { ActionBar, RadioGroupRoot, RadioGroupItem, RadioGroupIndicator, light } from "@fret_ui/app"
export component Main() {
    col(w: 100vw, h: 100vh) @theme(apply: light) {
        RadioGroupRoot::<String>(selected: "pro") {
            RadioGroupItem::<String>(value: "pro", label: "Professional") {
                fill indicator { RadioGroupIndicator() }
            }
        }
        ActionBar(key: "bar") { fill leading { text("Ready") } }
    }
}
"#,
        false,
        false,
    );
    for key in ["bar", "radio_dot"] {
        let node = node_by_key(&ui, key);
        assert_eq!(ui.tree.style(node).unwrap().opacity, 1.0, "{key}");
        assert_eq!(ui.tree.paint_bounds(node), ui.tree.bounds(node), "{key}");
    }
    assert_eq!(wake_demand(&ui), WakeDemand::Parked);
}

#[test]
fn group_and_indeterminate_marks_start_settled_then_fade() {
    let mut ui = mount(
        r#"@fret(1)
import { Checkbox, CheckboxGroup, ChoiceItem, light } from "@fret_ui/app"
extern changed: Bool
const items: List<ChoiceItem> = [{ id: 1u64, label: "Reports" }]
export component Main() {
    col(w: 100vw, h: 100vh) @theme(apply: light) {
        CheckboxGroup(items: items, selected: changed ? [] : [1u64])
        Checkbox(checked: changed ? true : null, label: "Mixed")
    }
}
"#,
        false,
        false,
    );
    let group = node_by_key(&ui, "checkbox_group");
    let mark = ui.tree.find_by_key(group, "checkbox_mark").unwrap();
    let glyphs = [
        ui.tree.children(mark)[0],
        node_by_key(&ui, "checkbox_mixed_glyph"),
    ];
    for id in glyphs {
        assert_eq!(ui.tree.style(id).unwrap().opacity, 1.0, "{id:?}");
        assert_eq!(ui.tree.paint_bounds(id), ui.tree.bounds(id));
    }
    assert_eq!(wake_demand(&ui), WakeDemand::Parked);
    change(&mut ui, true);
    advance_steps(&mut ui, Duration::from_millis(48));
    for id in glyphs {
        let alpha = ui.tree.style(id).unwrap().opacity;
        assert!(alpha > 0.0 && alpha < 1.0, "{alpha}");
        assert!(ui.tree.paint_bounds(id).unwrap().width < 14.0);
    }
    assert_parked_zero_alloc(&mut ui, 12, 60, "group marks");
    for id in glyphs {
        assert_eq!(ui.tree.style(id).unwrap().opacity, 0.0);
    }
}

#[test]
fn hidden_offcanvas_parks_an_infinite_spinner() {
    let source = STANDALONE
        .replace(".Icon", ".Offcanvas")
        .replace("SidebarProvider,", "Spinner, SidebarProvider,")
        .replace(
            "SidebarMenuButton(label: \"Project",
            "Spinner(key: \"busy\")\n                SidebarMenuButton(label: \"Project",
        );
    let mut ui = mount(&source, false, false);
    let spinner = node_by_key(&ui, "busy");
    assert_ne!(wake_demand(&ui), WakeDemand::Parked);
    change(&mut ui, true);
    advance_steps(&mut ui, Duration::from_millis(640));
    assert!(!ui.tree.is_painted(node_by_key(&ui, "sidebar")));
    assert!(!ui.tree.is_painted(spinner));
    assert_parked_zero_alloc(&mut ui, 1, 60, "offcanvas spinner");
    change(&mut ui, false);
    advance_steps(&mut ui, Duration::from_millis(640));
    assert!(ui.tree.is_painted(spinner));
    assert_ne!(wake_demand(&ui), WakeDemand::Parked);
}

#[test]
fn coarse_rails_keep_icons_centered_and_group_labels_in_flow() {
    let grouped = STANDALONE
        .replace("SidebarProvider,", "SidebarGroupLabel, SidebarProvider,")
        .replace(
            "Sidebar(collapsible: .Icon) {",
            "Sidebar(collapsible: .Icon) { SidebarGroupLabel(label: \"Project navigation\")",
        );
    for (source, key, name) in [
        (SIDEBAR, "app_sidebar_navigation", "sidebar"),
        (&grouped, "sidebar", "rail"),
    ] {
        let mut ui = mount(source, false, false);
        let mut env = SurfaceEnvironment::new(
            ViewportMetrics::new([SIZE[0] as f32, SIZE[1] as f32]),
            1.,
            1.,
        );
        env.pointer_coarse = true;
        ui.set_environment(env);
        pump_frame(&mut ui, Duration::ZERO);
        let nav = node_by_key(&ui, key);
        let label = ui.tree.find_by_key(nav, "sidebar_group_label");
        let label_height = |ui: &FretTester| {
            label
                .map(|id| ui.tree.bounds(id).unwrap().height)
                .unwrap_or_default()
        };
        let h = label_height(&ui);
        if source != SIDEBAR {
            assert!(h >= 28.0);
        }
        change(&mut ui, true);
        for step in [0, 64, 576] {
            advance_steps(&mut ui, Duration::from_millis(step));
            assert_eq!(label_height(&ui), h);
            if step != 576 {
                assert_eq!(ui.tree.reveal_natural_extent(nav, 0), Some(240.0));
            }
        }
        assert_eq!(ui.tree.bounds(nav).unwrap().width, 60.0);
        let frame = capture_gpu(&ui, SIZE).unwrap();
        save_motion_capture(&frame.image, &format!("{name}-coarse.png"));
        let y = 30 + if source == SIDEBAR { 0 } else { h as u32 + 8 };
        let ink: Vec<_> = (10..50)
            .filter(|&x| (y - 9..y + 9).any(|y| frame.image.pixel(x, y).unwrap()[0] < 175))
            .collect();
        let center = (ink.first().unwrap() + ink.last().unwrap() + 1) as f32 * 0.5;
        assert!((center - 30.).abs() <= 1., "{key} center {center}");
    }
}

#[test]
fn provider_duration_controls_actual_rail_travel() {
    let sample = |ms| {
        let source = STANDALONE.replace(
            "collapsed: changed",
            &format!("collapsed: changed, reveal_duration: {ms}ms"),
        );
        let mut ui = mount(&source, false, false);
        change(&mut ui, true);
        advance_steps(&mut ui, Duration::from_millis(64));
        ui.tree.bounds(node_by_key(&ui, "sidebar")).unwrap().width
    };
    let (fast, slow) = (sample(100), sample(400));
    assert!(
        fast > 48.0 && slow < 240.0 && fast + 60.0 < slow,
        "{fast} vs {slow}"
    );
}

#[test]
fn rating_respects_editability_and_snaps_on_press() {
    for option in ["disabled: true", "read_only: true", "allow_half: true"] {
        let mut ui = mount(&CHOICES.replace("allow_half: true", option), false, false);
        let stars = node_by_key(&ui, "stars");
        let first = ui.tree.children(stars)[0];
        let rect = ui.tree.bounds(first).unwrap();
        let at = [rect.x + 12.0, rect.y + 14.0];
        ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, at));
        pump_frame(&mut ui, Duration::from_millis(16));
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, at));
        pump_frame(&mut ui, Duration::ZERO);
        let scale = ui.tree.paint_bounds(first).unwrap().width / rect.width;
        let expected = if option == "allow_half: true" {
            1.08
        } else {
            1.0
        };
        assert!((scale - expected).abs() < 0.001, "{option} scale {scale}");
    }
}
