use std::{num::NonZeroUsize, sync::OnceLock, time::Duration};

use fret_core::{
    ChangeSource, NodeKind, PathId, SeatId, TransactionId, UiAction, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
    semantics::{SemanticsFlags, SemanticsNode},
};
use fret_data::{
    ContainerAxisProof, DataStore, PathPrivacy, UiValue, blueprint::parse_blueprint_with_tags,
};
use fret_devtools::{
    BatchTrace, DevTools, DevToolsParts, DevToolsSkin, DevToolsView, FrameHistoryBarChart,
    FrameTiming, LatencyHistogram, PerfHistory, ProfilerFlameGraph, StageTiming, TimingDevice,
    TimingSeries, TimingStage, actions, workbench::inspector::InspectorSnapshot,
};
use fret_render::{
    BatchBreakReason, BlendMode, Color, DamageRegion, DrawCmd, DrawList, Rect, TextureId,
};

use crate::MAX_INPUT_BYTES;

const FUZZ_PANEL_SKIN: &str = r#"@fret(1)
action select_view(String) = "fret.devtools.view"
action select_path(Int) = "fret.devtools.select-path"
action store_page(String) = "fret.devtools.store-page"
action apply_draft() = "fret.devtools.apply-draft"
action close() = "fret.devtools.close"

struct Placeholder {}

export component FuzzPanel() {
    state view: String = "elements"
    state elements: Placeholder? = null
    state element_query: String = ""
    state style: Placeholder? = null
    state store_model: Placeholder? = null
    state store_query: String = ""
    state store_draft: String = ""
    state events: Placeholder? = null
    state perf: Placeholder? = null

    devtools_panel(w: 240dp, h: 220dp, cpu_color: #eabe65, gpu_color: #83d697) {
        col(w: 1fr, h: 1fr) {
            col as part elements {
                scroll_view(key: "rows", w: 180dp, h: 64dp, axis: .y) {
                    host_slot(key: "element_rows", w: .fill, h: .fit) as part element_rows
                }
            }
            frame as part style
            col as part store {
                frame &store_trigger(w: 40dp, h: 20dp)
            }
            frame as part events
            col as part perf {
                frame(w: 180dp, h: 60dp) as part perf_plot
            }
        }
    }
}

export component FuzzRow() {
    state label: String = ""
    state depth: Int = 0
    state branch: Bool = false
    state expanded: Bool = false
    state selected: Bool = false
    devtools_element(h: 20dp) {
        text(label) as part item
    }
}
"#;

fn cached_skin() -> &'static DevToolsSkin {
    static SKIN: OnceLock<DevToolsSkin> = OnceLock::new();
    SKIN.get_or_init(|| {
        let module = parse_blueprint_with_tags(FUZZ_PANEL_SKIN, DevToolsParts::TAGS)
            .expect("fuzz devtools skin parses")
            .compile(DevToolsParts::TAGS)
            .expect("fuzz devtools skin compiles");
        DevToolsSkin::new(module, "FuzzPanel", "FuzzRow", 20.0, 4)
    })
}

/// Summary of one deterministic `fret-devtools` draft, perf, and snapshot fuzz pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DevToolsDraftReport {
    pub draft_attempts: usize,
    pub perf_frames: usize,
    pub flame_ops: usize,
    pub latency_samples: usize,
    pub snapshot_marks: usize,
    pub snapshot_truncated: bool,
}

const ADVERSARIAL_DRAFTS: &[&str] = &[
    "",
    "null",
    "true",
    "false",
    "0",
    "-1",
    "9223372036854775807",
    "1844674407374883647",
    "18446744073709551615",
    "NaN",
    "nan",
    "inf",
    "-inf",
    "infinity",
    "-infinity",
    "1e-320",
    "1e309",
    "3.25",
    "1.0, 2.0",
    "NaN, 1.0",
    "1.0, inf, 0.0",
    "0.0, 0.0, 0.0, -inf",
    "#f0a",
    "#12345678",
    "#gggggg",
    "1.0, 0.5, 0.25, 0.5",
    "1.0, 0.5, 0.25, -0.1",
    "1.0, 0.5, 0.25, 1.01",
    "1.0, 0.5, 0.25, NaN",
    "auto",
    "min-content",
    "max-content",
    "16dp",
    "24.5px",
    "50%",
    "10vw",
    "10vh",
    "5vmin",
    "5vmax",
    "1.5rem",
    "NaNpx",
    "infdp",
    "-infrem",
    "42",
    "שלום\u{202E}RTL\u{202C}🌍",
];

fn value_is_finite(value: &UiValue) -> bool {
    match value {
        UiValue::F64(v) => v.is_finite(),
        UiValue::Vec2(v) => v.iter().all(|c| c.is_finite()),
        UiValue::Vec3(v) => v.iter().all(|c| c.is_finite()),
        UiValue::Vec4(v) => v.iter().all(|c| c.is_finite()),
        UiValue::Color(c) => {
            c.r.is_finite()
                && c.g.is_finite()
                && c.b.is_finite()
                && c.a.is_finite()
                && (0.0..=1.0).contains(&c.a)
        }
        UiValue::Length(
            Length::Px(v)
            | Length::Percent(v)
            | Length::Vw(v)
            | Length::Vh(v)
            | Length::Vmin(v)
            | Length::Vmax(v)
            | Length::Rem(v),
        ) => v.is_finite(),
        _ => true,
    }
}

fn fuzz_store_drafts(input: &[u8]) -> usize {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let surface = tree.spawn(NodeKind::Box, Default::default());
    let panel_host = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .expect("spawn panel host");

    // Seed writable paths covering every ValueKind plus non-scalar and secret paths.
    let typed_paths: Vec<PathId> = vec![
        ("fuzz.bool", UiValue::Bool(false)),
        ("fuzz.i64", UiValue::I64(7)),
        ("fuzz.u64", UiValue::U64(9)),
        ("fuzz.f64", UiValue::F64(1.5)),
        ("fuzz.str", UiValue::from("hello")),
        ("fuzz.vec2", UiValue::Vec2([1.0, 2.0])),
        ("fuzz.vec3", UiValue::Vec3([1.0, 2.0, 3.0])),
        ("fuzz.vec4", UiValue::Vec4([1.0, 2.0, 3.0, 4.0])),
        (
            "fuzz.color",
            UiValue::Color(Color::from_linear(0.2, 0.4, 0.6, 1.0)),
        ),
        ("fuzz.length", UiValue::Length(Length::Px(12.0))),
        ("fuzz.texture", UiValue::Texture(TextureId(3))),
        ("fuzz.list", UiValue::List([UiValue::I64(1)].into())),
        ("fuzz.null", UiValue::Null),
    ]
    .into_iter()
    .map(|(name, value)| {
        let path = store.path(name);
        let _ = store.set(path, value);
        path
    })
    .collect();

    let secret_path = store.path("fuzz.secret_token");
    let _ = store.set(secret_path, UiValue::from("top-secret-42"));
    assert!(store.set_privacy(secret_path, PathPrivacy::Secret));

    let mut tools = DevTools::default();
    tools
        .open(&mut tree, &mut store, surface, panel_host, cached_skin())
        .expect("open fuzz devtools");
    tools
        .set_view(&mut tree, &mut store, DevToolsView::Store)
        .expect("switch to Store view");
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
    tools
        .sync(&mut tree, &mut store, &mut [])
        .expect("initial sync");

    let trigger_source = tools
        .panel_node("store_trigger")
        .expect("panel store trigger exists");
    let draft_port = tools
        .panel_state_path("store_draft")
        .expect("store_draft port exists");
    let query_port = tools
        .panel_state_path("store_query")
        .expect("store_query port exists");
    let origin = tree.surface_origin(surface);

    let select_action_id = store.action_interner_mut().intern(actions::SELECT_PATH);
    let apply_action_id = store.action_interner_mut().intern(actions::APPLY_DRAFT);
    let page_action_id = store.action_interner_mut().intern(actions::STORE_PAGE);

    let mut attempts = 0usize;
    let mut tx_seq = 1u64;

    for (idx, chunk) in input.chunks(4).take(48).enumerate() {
        let target_idx = usize::from(chunk[0]) % (typed_paths.len() + 1);
        let target = if target_idx == typed_paths.len() {
            secret_path
        } else {
            typed_paths[target_idx]
        };

        let select_action = UiAction::Trigger {
            source: trigger_source,
            action: select_action_id,
            surface: origin,
            payload: Some(UiValue::I64(i64::from(target.0))),
            point: None,
            source_kind: ChangeSource::Mouse,
            seat: SeatId::PRIMARY,
            tx: TransactionId(tx_seq),
            command_context: None,
        };
        tx_seq = tx_seq.wrapping_add(1);
        let _ = tools.handle_action(&mut tree, &mut store, &mut [], &select_action);

        let draft_mode = chunk.get(1).copied().unwrap_or(0);
        let draft_text: String = if draft_mode & 1 == 0 {
            ADVERSARIAL_DRAFTS[usize::from(draft_mode >> 1) % ADVERSARIAL_DRAFTS.len()].to_owned()
        } else {
            let start = usize::from(chunk.get(2).copied().unwrap_or(0)) % input.len();
            let len = usize::from(chunk.get(3).copied().unwrap_or(8)).min(48);
            let end = (start + len).min(input.len());
            String::from_utf8_lossy(&input[start..end]).into_owned()
        };
        let _ = store.set(draft_port, draft_text.as_str().into());

        let apply_payload = if idx % 7 == 0 {
            Some(UiValue::F64(f64::NAN))
        } else {
            None
        };
        let apply_action = UiAction::Trigger {
            source: trigger_source,
            action: apply_action_id,
            surface: origin,
            payload: apply_payload,
            point: None,
            source_kind: ChangeSource::Keyboard,
            seat: SeatId::PRIMARY,
            tx: TransactionId(tx_seq),
            command_context: None,
        };
        tx_seq = tx_seq.wrapping_add(1);
        let _ = tools.handle_action(&mut tree, &mut store, &mut [], &apply_action);
        attempts += 1;

        if idx % 5 == 0 {
            let query = match draft_mode % 4 {
                0 => "",
                1 => "FUZZ.",
                2 => "secret",
                _ => "שלום",
            };
            let _ = store.set(query_port, query.into());
            let page_cmd = match draft_mode % 3 {
                0 => "next",
                1 => "prev",
                _ => "unknown",
            };
            let page_action = UiAction::Trigger {
                source: trigger_source,
                action: page_action_id,
                surface: origin,
                payload: Some(page_cmd.into()),
                point: None,
                source_kind: ChangeSource::Mouse,
                seat: SeatId::PRIMARY,
                tx: TransactionId(tx_seq),
                command_context: None,
            };
            tx_seq = tx_seq.wrapping_add(1);
            let _ = tools.handle_action(&mut tree, &mut store, &mut [], &page_action);
        }

        if idx % 4 == 0 {
            tools
                .sync(&mut tree, &mut store, &mut [])
                .expect("sync store view");
        }
    }

    // Invariants: every public typed path remains finite; secret path was never overwritten.
    for &path in &typed_paths {
        if let Some(value) = store.get(path) {
            assert!(
                value_is_finite(value),
                "non-finite or out-of-range value accepted into store: {value:?}"
            );
        }
    }
    assert_eq!(
        store.get(secret_path),
        Some(&UiValue::from("top-secret-42")),
        "secret path must never be mutated through DevTools Store draft editing"
    );

    tools
        .close(&mut tree, &mut store, &mut [])
        .expect("close fuzz devtools");
    attempts
}

fn stage_from_byte(byte: u8) -> TimingStage {
    match byte % 9 {
        0 => TimingStage::Input,
        1 => TimingStage::Bindings,
        2 => TimingStage::Layout,
        3 => TimingStage::Paint,
        4 => TimingStage::Upload,
        5 => TimingStage::Render,
        6 => TimingStage::Present,
        7 => TimingStage::Custom(u16::from(byte)),
        _ => TimingStage::Custom(u16::MAX),
    }
}

fn fuzz_perf_and_flame(input: &[u8]) -> (usize, usize, usize) {
    let cap = NonZeroUsize::new(usize::from(input[0] % 16) + 1).expect("nonzero");
    let mut history = PerfHistory::new(cap);
    let mut perf_frames = 0usize;

    let ordinals = [0u64, 1, 2, u64::MAX - 2, u64::MAX - 1, u64::MAX];
    for (idx, chunk) in input.chunks(4).take(40).enumerate() {
        let frame = if chunk[0] & 1 == 0 {
            ordinals[usize::from(chunk[0] >> 1) % ordinals.len()]
        } else {
            u64::from(chunk[0]).wrapping_add(u64::from(chunk.get(1).copied().unwrap_or(0)) << 8)
        };
        let stage = stage_from_byte(chunk.get(1).copied().unwrap_or(0));
        let cpu_us = u64::from(chunk.get(2).copied().unwrap_or(1)) * 100;
        let gpu_us = u64::from(chunk.get(3).copied().unwrap_or(0)) * 100;
        let timing = StageTiming::new(
            (cpu_us > 0).then(|| Duration::from_micros(cpu_us)),
            (gpu_us > 0).then(|| Duration::from_micros(gpu_us)),
        );
        if idx % 3 == 0 {
            history.record(FrameTiming::new(frame, [(stage, timing)].into()));
        } else {
            history.record_stages(frame, &[(stage, timing)]);
        }
        perf_frames += 1;
    }

    let budgets = [Duration::from_millis(8), Duration::from_millis(16)];
    let series = TimingSeries::new(TimingStage::Layout, TimingDevice::Cpu);
    let chart = FrameHistoryBarChart::new(&history, series, &budgets);
    let _ = chart.studio_view();
    for x in [
        -0.5,
        0.0,
        0.25,
        0.5,
        0.999_999,
        1.0,
        f64::NAN,
        f64::INFINITY,
    ] {
        let _ = chart.hit_test(x);
    }

    // ProfilerFlameGraph: nested push, u64::MAX load_frame, zoom_by, pan_nanos, select_bar.
    let mut flame = ProfilerFlameGraph::new(NonZeroUsize::new(32).expect("nonzero"));
    let mut flame_ops = 0usize;
    let mut cursor_ns = 0u64;
    let mut last_span = None;
    for chunk in input.chunks(3).take(24) {
        let start = Duration::from_nanos(cursor_ns);
        let dur = Duration::from_nanos(u64::from(chunk[0]).saturating_mul(1_000));
        let end = start.saturating_add(dur);
        let stage = stage_from_byte(chunk.get(1).copied().unwrap_or(0));
        let device = if chunk.get(2).copied().unwrap_or(0) & 1 == 0 {
            TimingDevice::Cpu
        } else {
            TimingDevice::Gpu
        };
        let parent = if chunk[0] & 2 == 0 { None } else { last_span };
        if let Some(id) = flame.push(TimingSeries::new(stage, device), start..end, parent) {
            last_span = Some(id);
            if parent.is_none() {
                cursor_ns = end.as_nanos().min(u64::MAX as u128) as u64;
            }
        }
        flame_ops += 1;
    }

    for factor in [
        0.0,
        -0.0,
        -2.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        0.5,
        2.0,
        1e300,
    ] {
        let _ = flame.zoom_by(factor);
        flame_ops += 1;
    }
    for delta in [i128::MIN, -1_000_000, 0, 1_000_000, i128::MAX] {
        flame.pan_nanos(delta);
        flame_ops += 1;
    }
    flame.set_depths(0..usize::MAX);
    let _ = flame.select_bar("0:0");
    let _ = flame.select_bar("invalid:handle");
    let _ = flame.select_bar(&String::from_utf8_lossy(&input[..input.len().min(24)]));
    let _ = flame.select_at(0.5, 0);
    let _ = flame.studio_view();
    let _ = flame.studio_view_with_stage_ids();

    // Load u64::MAX frame directly from history into flame graph.
    let _ = flame.load_frame(&history, u64::MAX, TimingDevice::Cpu);
    let _ = flame.load_frame(&history, u64::MAX, TimingDevice::Gpu);
    let _ = flame.zoom_by(2.0);
    let _ = flame.zoom_by(0.0);
    flame_ops += 4;

    // LatencyHistogram: wraparound + quantile monotonicity.
    let mut hist = LatencyHistogram::new();
    let mut latency_samples = 0usize;
    let count = if input[0] & 0x80 != 0 { 1_050 } else { 128 };
    for i in 0..count {
        let b0 = input[i % input.len()];
        let b1 = input[(i.wrapping_mul(7) + 1) % input.len()];
        let duration = match b0 % 5 {
            0 => 0,
            1 => u32::MAX,
            _ => (u32::from(b0) << 8) | u32::from(b1),
        };
        let budget = match b1 % 4 {
            0 => 0,
            1 => u32::MAX,
            _ => 16_666,
        };
        hist.record(duration, budget);
        latency_samples += 1;
    }
    assert!(hist.len() <= 1_000);
    assert!(hist.breached_count() <= hist.len());
    if let (Some(p50), Some(p95), Some(p99), Some(p999), Some(max)) =
        (hist.p50(), hist.p95(), hist.p99(), hist.p999(), hist.max())
    {
        assert!(p50 <= p95 && p95 <= p99 && p99 <= p999 && p999 <= max);
    }

    (perf_frames, flame_ops, latency_samples)
}

fn fuzz_inspector_snapshot(input: &[u8]) -> (usize, bool) {
    let viewport = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut snapshot = InspectorSnapshot::new(u64::MAX, viewport);

    // Unbalanced transforms (> MAX_TRANSFORM_DEPTH = 64 pushes + extra pops + singular/NaN matrices).
    let mut draw = DrawList::new();
    let normal_tx = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [10.0, 20.0, 0.0, 1.0],
    ];
    let nan_tx = [
        [f32::NAN, 0.0, 0.0, 0.0],
        [0.0, f32::INFINITY, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let zero_tx = [[0.0; 4]; 4];

    // Explicitly push > 64 nested transforms and underflow PopTransform.
    for _ in 0..72 {
        draw.push_transform(normal_tx);
    }
    draw.push(DrawCmd::PushLayer {
        bounds: Rect::new(0.0, 0.0, 100.0, 80.0),
        opacity: 0.8,
        blend_mode: BlendMode::SrcOver,
        effect: None,
    });
    for &byte in input.iter().take(128) {
        match byte % 7 {
            0 => draw.push_transform(normal_tx),
            1 => draw.push_transform(nan_tx),
            2 => draw.push_transform(zero_tx),
            3 => draw.push(DrawCmd::PopTransform),
            4 => draw.push(DrawCmd::PushLayer {
                bounds: Rect::new(f32::from(byte), 10.0, 40.0, 30.0),
                opacity: 1.0,
                blend_mode: BlendMode::SrcOver,
                effect: None,
            }),
            5 => draw.push(DrawCmd::PushLayer {
                bounds: Rect::new(f32::NAN, f32::INFINITY, -10.0, 20.0),
                opacity: 1.0,
                blend_mode: BlendMode::SrcOver,
                effect: None,
            }),
            _ => draw.push(DrawCmd::PopLayer),
        }
    }
    for _ in 0..96 {
        draw.push(DrawCmd::PopTransform);
    }
    snapshot.record_isolation(&draw);

    // Exercise CAPACITY = 512 boundary and clipping.
    let mut damage = DamageRegion::EMPTY;
    damage.add(Rect::new(-20.0, -20.0, 100.0, 100.0));
    snapshot.record_damage(damage);
    snapshot.record_container(
        1,
        Rect::new(10.0, 10.0, 50.0, 50.0),
        ContainerAxisProof::Inline,
    );
    snapshot.record_node_bytes(2, Rect::new(20.0, 20.0, 60.0, 60.0), 512);
    snapshot.record_batches((0..16u32).map(|i| {
        BatchTrace::new(
            Rect::new(f32::from((i * 7) as u8), 0.0, 20.0, 20.0),
            i,
            BatchBreakReason::PipelineKind,
        )
    }));

    if input[0] & 1 == 1 {
        for i in 0..(InspectorSnapshot::CAPACITY + 32) {
            snapshot.record_alpha_bounds(
                i as u64,
                Rect::new((i % 700) as f32, (i % 500) as f32, 12.0, 12.0),
            );
        }
        assert!(snapshot.truncated());
    }
    assert!(snapshot.marks().len() <= InspectorSnapshot::CAPACITY);
    for mark in snapshot.marks() {
        let b = mark.bounds();
        assert!(
            b.x.is_finite()
                && b.y.is_finite()
                && b.width.is_finite()
                && b.height.is_finite()
                && b.width > 0.0
                && b.height > 0.0,
            "snapshot mark must have finite positive bounds: {b:?}"
        );
    }

    // SECRET redaction invariant on InspectorSnapshot::inspect_node.
    let mut tree = UiTree::new();
    let secret = tree.spawn(NodeKind::Text("password".into()), Default::default());
    let _ = tree.node_mut(secret).map(|mut node| {
        let _ = node.set_key("super_secret_key");
        let _ = node.set_semantics(Some(SemanticsNode::default().with(|s| {
            s.flags = SemanticsFlags::SECRET;
        })));
    });
    snapshot.inspect_node(&tree, secret);
    assert_eq!(
        snapshot.source_origin(),
        None,
        "SECRET node must redact source_origin"
    );
    assert!(
        snapshot
            .node_label()
            .is_none_or(|label| !label.contains("super_secret_key")),
        "SECRET node must not leak key in fallback label: {:?}",
        snapshot.node_label()
    );

    (snapshot.marks().len(), snapshot.truncated())
}

/// Fuzzes `DevTools` Store draft parsing across all `ValueKind`s, `PerfHistory`,
/// `ProfilerFlameGraph`, `LatencyHistogram`, and `InspectorSnapshot`.
pub fn devtools_draft_parser(input: &[u8]) -> Option<DevToolsDraftReport> {
    if input.is_empty() || input.len() > MAX_INPUT_BYTES {
        return None;
    }
    let draft_attempts = fuzz_store_drafts(input);
    let (perf_frames, flame_ops, latency_samples) = fuzz_perf_and_flame(input);
    let (snapshot_marks, snapshot_truncated) = fuzz_inspector_snapshot(input);
    Some(DevToolsDraftReport {
        draft_attempts,
        perf_frames,
        flame_ops,
        latency_samples,
        snapshot_marks,
        snapshot_truncated,
    })
}
