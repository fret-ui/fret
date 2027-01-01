use std::{
    mem::size_of,
    time::{Duration, Instant},
};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, PointerButton, PointerId, PseudoState, UiAction,
    WakeDemand,
    input::PointerPhase,
    layout::Direction,
    paint::{PaintCache, extract_draw_list_unobserved},
    semantics::SemanticsRole,
};
use fret_data::UiValue;
use fret_render::DrawList;
use fret_test::{Finder, Frame, FretTester, measure_allocations};

use crate::{
    craft_harness::{keyed, only, required_bounds, required_text, text_glyphs_with_clip},
    enterprise_dashboard::{self as dashboard, ADAPTER, ROW_HEIGHT, SIZE, TASKS, VISIBLE},
};

const FRAME: Duration = Duration::from_millis(16);
const SAMPLES: usize = 48;
const TAB_SAMPLES: usize = 24;

fn present(ui: &mut FretTester, elapsed: Duration) -> Frame {
    // FretTester drives a split frame. Admit pending redraws before its publication step.
    ui.tree.admit_anim_frame_requests(ui.root());
    ui.pump(elapsed).unwrap()
}

fn assert_toolbar(ui: &FretTester) {
    let button = |ui: &FretTester, label| {
        required_bounds(
            ui,
            only(
                ui,
                Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
            ),
        )
    };
    let view = button(ui, "View");
    let export = button(ui, "Export");
    assert_eq!(view.y.round(), export.y.round());
    assert_eq!(view.height.round(), export.height.round());
    assert_eq!((view.x + view.width - export.x).round(), 0.0);

    for key in [
        "task-filter-tabs",
        "task-grouping",
        "task-filter-team",
        "task-filter-priority",
    ] {
        let item = required_bounds(ui, keyed(ui, key));
        assert!(
            (item.height - view.height).abs() <= 1.0,
            "{key} {item:?} vs button {view:?}"
        );
        assert!(
            (item.y - view.y).abs() <= 1.0,
            "{key} {item:?} vs button {view:?}"
        );
    }

    let baseline = |caption| {
        let bounds = required_bounds(ui, required_text(ui, caption));
        let mut baselines = text_glyphs_with_clip(ui)
            .filter(|(_, glyph, _)| {
                // Layout bounds measure the ink. Glyph origins sit on the baseline.
                glyph.x >= bounds.x - 1.0
                    && glyph.x <= bounds.x + bounds.width
                    && glyph.y >= view.y
                    && glyph.y <= view.y + view.height
            })
            .map(|(_, glyph, clip)| {
                assert!(
                    clip.is_none_or(|clip| clip.contains(glyph.x, glyph.y)),
                    "{caption} is clipped"
                );
                glyph.y
            });
        let first = baselines
            .next()
            .unwrap_or_else(|| panic!("no glyphs for {caption} at {bounds:?}"));
        assert!(
            baselines.all(|y| (y - first).abs() <= 0.5),
            "{caption} spans multiple baselines"
        );
        first
    };
    let button_baseline = baseline("View");
    for caption in ["All tasks", "List", "All teams", "Any priority", "Export"] {
        let item_baseline = baseline(caption);
        assert!(
            (item_baseline - button_baseline).abs() <= 2.0,
            "{caption} baseline {item_baseline} vs {button_baseline}"
        );
    }
}

fn heap_payload(value: &UiValue) -> usize {
    match value {
        UiValue::Str(text) => text.len(),
        UiValue::List(list) => {
            size_of_val(list.as_ref()) + list.iter().map(heap_payload).sum::<usize>()
        }
        UiValue::Object(fields) => fields
            .iter()
            .map(|(key, value)| size_of_val(key) + size_of_val(value) + heap_payload(value))
            .sum(),
        _ => 0,
    }
}

#[test]
fn enterprise_dashboard_nested_select_dismisses_before_its_dialog() {
    let mut ui = dashboard::mount(
        dashboard::compile(0),
        SIZE,
        Direction::Ltr,
        false,
        &dashboard::rows(),
    );
    dashboard::open_editor(&mut ui);
    let option = Finder::Label("Jordan Lee").and(Finder::Role(SemanticsRole::Option));
    assert_eq!(ui.find_all(&option).len(), 1);
    required_text(&ui, "Changes synced. Your workbench is up to date.");
    crate::craft_harness::key_down(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();
    assert!(ui.find_all(&option).is_empty());
    only(&ui, Finder::Role(SemanticsRole::Dialog));
    crate::craft_harness::key_down(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();
    assert!(ui.find_all(&Finder::Role(SemanticsRole::Dialog)).is_empty());
}

#[test]
fn enterprise_dashboard_command_shortcut_and_task_selection() {
    let mut ui = dashboard::mount(
        dashboard::compile(0),
        SIZE,
        Direction::Ltr,
        false,
        &dashboard::rows(),
    );
    let checkbox = Finder::Label("Select OPS-00001").and(Finder::Role(SemanticsRole::CheckBox));
    let node = only(&ui, &checkbox);
    assert!(!ui.tree.pseudo_state(node).contains(PseudoState::CHECKED));
    ui.click(&checkbox, true).unwrap();
    ui.pump_until_settled().unwrap();
    assert!(ui.tree.pseudo_state(node).contains(PseudoState::CHECKED));
    ui.take_output();

    let command = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Character("k".into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        ),
        repeat: false,
    };
    ui.dispatch(command);
    let output = ui.take_output();
    let [UiAction::Trigger { action, .. }] = output.actions() else {
        panic!("expected one workspace shortcut action, got {output:?}");
    };
    assert_eq!(
        ui.store.action_interner().resolve(*action),
        Some(dashboard::OPEN_COMMANDS)
    );
    let command_open = ui.store.path(dashboard::COMMANDS_OPEN);
    assert!(ui.store.set(command_open, true.into()));
    ui.pump_until_settled().unwrap();
    let panel = only(&ui, Finder::Label("Workspace commands"));
    assert!(
        ui.tree
            .visual_bounds(panel)
            .is_some_and(|bounds| bounds.width > 200.0 && bounds.height > 100.0)
    );
}

fn measure<const N: usize>(label: &str, mut tick: impl FnMut(), p95_budget: Duration) -> u64 {
    let mut samples = [Duration::ZERO; N];
    let (_, allocations) = measure_allocations(|| {
        for sample in &mut samples {
            let start = Instant::now();
            tick();
            *sample = start.elapsed();
        }
    });
    samples.sort_unstable();
    let median = (samples[(N - 1) / 2].as_secs_f64() + samples[N / 2].as_secs_f64()) * 500_000.0;
    let p95 = samples[(N * 95).div_ceil(100) - 1];
    eprintln!(
        "enterprise phase={label} frames={N} median_us={median:.2} p95_us={:.2} heap_allocations={allocations}",
        p95.as_secs_f64() * 1_000_000.0
    );
    assert_timing(label, p95, p95_budget);
    allocations
}

fn assert_timing(phase: &str, elapsed: Duration, budget: Duration) {
    // Run the wall-clock gate in isolation on a machine reserved for measurement.
    // Work, allocation and quiescence assertions run in every craft-oracle pass.
    if std::env::var_os("FRET_ENTERPRISE_TIMING").is_some() {
        assert!(elapsed < budget, "{phase} {elapsed:?} exceeded {budget:?}");
    }
}

#[test]
fn enterprise_dashboard_virtualizes_tasks_and_preserves_toolbar_geometry() {
    let start = Instant::now();
    let compiled = dashboard::compile(0);
    let compile = start.elapsed();
    let rows = dashboard::rows();
    assert_eq!(rows.len(), TASKS);
    // Payload and draw-stream storage. Container slack, allocator headers and runtime caches are excluded.
    let payload_bytes =
        rows.capacity() * size_of::<UiValue>() + rows.iter().map(heap_payload).sum::<usize>();
    let start = Instant::now();
    let mut ui = dashboard::mount(compiled, SIZE, Direction::Ltr, false, &rows);
    let mount = start.elapsed();
    let viewport = keyed(&ui, "data_table_viewport");
    let live_nodes = ui.tree.node_ids().count();
    let draw_bytes = size_of_val(ui.draw_list().glyphs()) + size_of_val(ui.draw_list().commands());
    eprintln!(
        "enterprise rows={TASKS} compile_ms={:.2} mount_ms={:.2} live_nodes={live_nodes} row_payload_bytes={payload_bytes} draw_stream_bytes={draw_bytes}",
        compile.as_secs_f64() * 1_000.0,
        mount.as_secs_f64() * 1_000.0
    );
    assert!(live_nodes < 1_200, "{live_nodes} retained nodes");
    assert!(payload_bytes < 10 * 1024 * 1024 && draw_bytes < 512 * 1024);
    assert_timing("compile", compile, Duration::from_secs(10));
    assert_timing("mount", mount, Duration::from_secs(2));
    assert_toolbar(&ui);

    let viewport_bounds = required_bounds(&ui, viewport);
    let points = [
        [viewport_bounds.x + 80.0, viewport_bounds.y + 18.0],
        [viewport_bounds.x + 80.0, viewport_bounds.y + 54.0],
    ];
    let mut index = 0;
    let mut hover = || {
        index ^= 1;
        ui.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: points[index],
            delta: [0.0; 2],
        });
        present(&mut ui, FRAME);
    };
    for _ in 0..SAMPLES {
        hover();
    }
    let hover_allocations = measure::<SAMPLES>("hover", hover, FRAME);

    let mut at = 0;
    let mut scroll = || {
        at ^= 1;
        assert!(ui.tree.set_scroll_offset(viewport, [0.0, at as f32 * 8.0]));
        assert!(present(&mut ui, FRAME).repainted());
    };
    for _ in 0..SAMPLES {
        scroll();
    }
    let scroll_allocations = measure::<SAMPLES>("warm_host_scroll", scroll, FRAME);

    let root = ui.root();
    let scale = ui.scale_factor();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let mut scroll_paint = || {
        at ^= 1;
        assert!(ui.tree.set_scroll_offset(viewport, [0.0, at as f32 * 8.0]));
        let (tree, text) = ui.tree_and_text_cache();
        extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
    };
    for _ in 0..SAMPLES {
        scroll_paint();
    }
    assert_eq!(
        measure::<SAMPLES>("warm_scroll_paint", scroll_paint, FRAME),
        0,
        "warmed paint extraction must allocate 0 B"
    );

    let last = TASKS - VISIBLE;
    let mut sample = 0;
    const WINDOWS: usize = 12;
    // Disjoint windows exercise row rebinding and provider work separately from offset-only paint.
    let window_allocations = measure::<WINDOWS>(
        "window_scroll",
        || {
            let first = 1 + (last - 1) * sample / (WINDOWS - 1);
            let snapshot = dashboard::snapshot(&rows, sample as u64 + 2, first..first + VISIBLE);
            ui.with_mount(|_, _, _, mount| mount.stage_virtual_adapter(ADAPTER, snapshot).unwrap())
                .unwrap();
            assert!(
                ui.tree
                    .set_scroll_offset(viewport, [0.0, first as f32 * ROW_HEIGHT])
            );
            assert!(present(&mut ui, FRAME).repainted());
            sample += 1;
        },
        Duration::from_secs(2),
    );
    let full_offset = last as f32 * ROW_HEIGHT;
    assert!(ui.tree.scroll_offset(viewport)[1] >= full_offset - 1.0);
    required_text(&ui, "OPS-10000");
    assert!(ui.tree.node_ids().count() < 1_200);

    let tabs = ["My team", "All tasks"].map(|label| {
        let node = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Tab)),
        );
        let rect = required_bounds(&ui, node);
        (
            node,
            [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0],
        )
    });
    let mut next = 0;
    let mut switch = || {
        let (node, point) = tabs[next];
        for phase in [
            PointerPhase::Move([0.0; 2]),
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Mouse, point));
        }
        assert!(present(&mut ui, FRAME).repainted());
        assert!(ui.tree.pseudo_state(node).contains(PseudoState::SELECTED));
        next ^= 1;
    };
    for _ in 0..4 {
        switch();
    }
    // State changes currently republish the compiled surface. Bound the allocation
    // count independently of the wall-clock guard for that work.
    let tab_allocations = measure::<TAB_SAMPLES>("tab_switch", switch, Duration::from_secs(2));

    let mut idle = ui.pump_until_settled().unwrap();
    for _ in 0..8 {
        let WakeDemand::OneShotDeadline { deadline_ns } = idle.wake() else {
            break;
        };
        let remaining = deadline_ns.saturating_sub(ui.tree.frame_monotonic_ns());
        assert!(remaining <= Duration::from_secs(1).as_nanos() as u64);
        idle = present(&mut ui, Duration::from_nanos(remaining) + FRAME);
    }
    assert_eq!(
        idle.wake(),
        WakeDemand::Parked,
        "wake sources: {:?}",
        ui.tree
            .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns()),
    );
    let idle = present(&mut ui, Duration::from_secs(1));
    assert_eq!(idle.wake(), WakeDemand::Parked);
    assert!(!idle.repainted());
    eprintln!("enterprise idle=Parked hz=0");
    assert!(hover_allocations <= 80 * SAMPLES as u64);
    assert!(
        scroll_allocations <= 80 * SAMPLES as u64,
        "warmed scroll allocated {scroll_allocations} times"
    );
    assert!(window_allocations < 46_000 * WINDOWS as u64);
    assert!(tab_allocations < 56_000 * TAB_SAMPLES as u64);
}
