use super::*;
use fret_bench::{
    fixtures::{ROW_HEIGHT, row_window},
    fret_support::{row_snapshot, set_path},
};
use fret_game::combat::{
    DamageNumberEvent, DamageNumberMotion, DamageNumberPool, format_damage_into,
};
use fret_render::Affine2d;
use std::{fmt::Write, ops::Range};

const LIST: &str = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view(key: "list", axis: .y, w: 100vw, h: 100vh, bg: #121b27) {
        for item in @virtual(rows, extent: 24px, capacity: 48, overscan: 2) {
            text(f"Message {item}", w: 100%, h: 24px, pad_x: 12px, font_size: 14px, color: #dcebf8, bg: item % 2 == 0 ? #23324b : #1b283c)
        }
    }
}"#;
fn virtual_scene(source: &str, rows: usize, values: &[(&str, UiValue)]) -> Scene {
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert(
            "rows",
            row_snapshot(rows, row_window(0., SIZE[1] as f32, rows), 1, |n| {
                UiValue::I64(n as i64)
            }),
        )
        .unwrap();
    let mut s = Scene::load(&compile_fretb(source), values, &[], &adapters);
    s.settle();
    s
}
struct Fling {
    list: NodeId,
    rows: usize,
    visible: Range<usize>,
    revision: u64,
    inertial: usize,
    peak: f32,
    tick_max_bytes: u64,
    warm: usize,
}
impl Work for Fling {
    fn input(&mut self, s: &mut Scene, i: usize) {
        let step = if (i / 96).is_multiple_of(2) {
            -ROW_HEIGHT
        } else {
            ROW_HEIGHT
        };
        let phase = match i % 96 {
            0 => PointerPhase::Down(PointerButton::Primary),
            1..=12 => PointerPhase::Move([0., step]),
            13 => PointerPhase::Up(PointerButton::Primary),
            _ => return,
        };
        s.dispatch(phase.at(
            PointerId::Touch(1),
            [80., 400. + (i % 96).min(12) as f32 * step],
        ));
    }
    fn controls(&mut self, s: &mut Scene, i: usize) {
        let before = s.tree.scroll_offset(self.list)[1];
        let tick = allocation_counter::measure(|| {
            let _ = s.tree.tick_animations(1. / 144.);
        });
        let offset = s.tree.scroll_offset(self.list)[1];
        self.peak = self.peak.max(offset);
        if i >= self.warm && i % 96 > 13 && offset != before {
            self.inertial += 1;
            self.tick_max_bytes = self.tick_max_bytes.max(tick.bytes_total);
        }
    }
    fn publish(&mut self, s: &mut Scene) {
        let next = row_window(
            s.tree.scroll_offset(self.list)[1],
            SIZE[1] as f32,
            self.rows,
        );
        if next != self.visible {
            self.revision += 1;
            let snapshot = row_snapshot(self.rows, next.clone(), self.revision, |n| {
                UiValue::I64(n as i64)
            });
            s.mount
                .set_virtual_adapter(&mut s.tree, &mut s.store, "rows", snapshot)
                .unwrap();
            self.visible = next;
        }
    }
}
fn list(id: &'static str, rows: usize, trace: &mut ChromeTraceRecorder) -> Report {
    let mut s = virtual_scene(LIST, rows, &[]);
    let mut gpu = Offscreen::new(SIZE, false).unwrap();
    let mut fling = Fling {
        rows,
        list: s.node("list"),
        visible: row_window(0., SIZE[1] as f32, rows),
        revision: 1,
        inertial: 0,
        peak: 0.,
        tick_max_bytes: 0,
        warm: warmup(),
    };
    let report = run(id, trace, &mut s, &mut gpu, &mut fling, Some(144));
    assert!(s.tree.len() <= 51);
    if samples() >= 64 {
        assert!(fling.inertial > 0 && fling.revision > 1);
    }
    if warmup() > 0 && fling.inertial > 0 {
        assert_eq!(fling.tick_max_bytes, 0, "steady inertial tick allocated");
    }
    let mut checked = false;
    s.mount.visit_virtual_viewports(&s.tree, |v| {
        assert_eq!(v.total_count(), rows);
        assert_eq!(v.visible(), fling.visible);
        let row = v.row_node(fling.visible.start).unwrap();
        let y = s.tree.visual_bounds(row).unwrap().y;
        assert!((-ROW_HEIGHT..1.).contains(&y), "row y = {y}");
        checked = true;
    });
    assert!(checked);
    let mut details = s.details(&gpu);
    details["model_rows"] = json!(rows);
    details["inertial_frames"] = json!(fling.inertial);
    details["window_revisions"] = json!(fling.revision);
    details["peak_offset_px"] = json!(fling.peak);
    details["inertial_tick_max_bytes"] =
        json!((fling.inertial > 0).then_some(fling.tick_max_bytes));
    details["zero_allocation_budget_met"] =
        json!(report.profile().unwrap().zero_allocation_frames == samples());
    report.with_profile_details(details)
}
const STUDIO: &str = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly preview: Int
state angle: Number = 90.0
skin Panel {
    radius: 16px
    bg: #26324a
    box_shadow: [{ color: #03071688, offset_y: 10px, blur: 18px }, { color: #ffffff30, inset: true, offset_y: 1px }]
}
export component Main() {
    split_pane(key: "split", default_value: 0.18, w: 100vw, h: 100vh, bg: #101927, color: #eaf5ff, font_size: 14px) {
        scroll_view(key: "list", axis: .y, w: 1fr, h: 100%, bg: #1c283a) @wire(headless::SplitPane::First) as part first {
            for item in @virtual(rows, extent: 24px, capacity: 48, overscan: 2) {
                text(f"    Mesh  /  Object {item}", h: 24px, w: 100%, color: #c4d9ed)
            }
        }
        frame(key: "divider", w: 6px, h: 100%, hit: .opaque, bg: #477aa0) @wire(headless::SplitPane::Handle) as part handle
        stack(key: "viewport", w: 1fr, h: 100%) @wire(headless::SplitPane::Second) as part second {
            col(key: "canvas", anchor: .top_start, offset_x: 40px, offset_y: 70px, w: 84%, h: 540px, skin: Panel, gap: 28px, pad: 24px) {
                text("Perspective   /   Shaded", font_size: 20px)
                frame(key: "preview", w: preview * 2px, h: 260px, bg: #598bc9, radius: 20px)
                text(f"Preview width   {preview * 2} px")
            }
            col(key: "inspector", skin: Panel, anchor: .top_end, offset_x: -30px, offset_y: 210px, w: 290px, h: 300px, pad: 20px, gap: 18px) {
                text("Transform", font_size: 20px)
                drag_number(key: "number", value <=> angle, min: 10.0, max: 260.0, step: 1.0) {
                    row(w: 246px, h: 36px) {
                        row(key: "handle", w: 120px, h: 36px, hit: .opaque, bg: #396495, align_y: .center, align_x: .center) @wire(headless::DragNumber::Handle) as export part handle { text("Scrub X") }
                        text_input(key: "editor", w: 126px, h: 36px, bg: #141e30) @wire(headless::DragNumber::Input) as export part input
                    }
                }
                text(f"Position X     {preview}")
                text(f"Bounds        {preview * 2} × 260")
            }
        }
    }
}"#;
struct Scrub {
    origin: [f32; 2],
    divider: [f32; 2],
    number: NodeId,
    last: i64,
    changes: usize,
}
impl Work for Scrub {
    fn input(&mut self, s: &mut Scene, i: usize) {
        let phase = i % 64;
        let dx = if i == 0 {
            s.tree.gesture_slop(PointerId::Touch(2)) + 8.
        } else if phase < 32 {
            2.
        } else {
            -2.
        };
        self.origin[0] += dx;
        self.divider[0] += dx;
        s.dispatch(PointerPhase::Move([dx, 0.]).at(PointerId::Mouse, self.origin));
        s.dispatch(PointerPhase::Move([dx, 0.]).at(PointerId::Touch(2), self.divider));
    }
    fn check(&mut self, s: &mut Scene, _: usize) {
        let left = s.visible_box(s.node("list"));
        let divider = s.visible_box(s.node("divider"));
        let viewport = s.visible_box(s.node("viewport"));
        let canvas = s.visible_box(s.node("canvas"));
        let inspector = s.visible_box(s.node("inspector"));
        let preview = s.visible_box(s.node("preview"));
        assert!(
            (left.width - self.divider[0] + 3.).abs() < 1.,
            "split drag {:?} vs {left:?}",
            self.divider
        );
        assert!(
            left.width > 200.
                && viewport.width > 900.
                && left.height == 800.
                && viewport.height == 800.
        );
        assert!(
            (left.x + left.width - divider.x).abs() < 0.01
                && (divider.x + divider.width - viewport.x).abs() < 0.01
        );
        assert!((viewport.x + viewport.width - SIZE[0] as f32).abs() < 0.01);
        assert_eq!([inspector.width, inspector.height], [290., 300.]);
        assert!(inspector.x >= viewport.x && canvas.intersection(inspector).is_some());
        assert_eq!(
            [preview.width, preview.height],
            [self.last as f32 * 2., 260.]
        );
    }
    fn controls(&mut self, s: &mut Scene, _: usize) {
        let control = s.base.control(self.number).expect("DragNumber");
        let value = s
            .base
            .state(control)
            .unwrap()
            .displayed_value()
            .as_f64()
            .unwrap() as i64;
        if value != self.last {
            self.changes += 1;
            self.last = value;
            set_path(&mut s.store, "preview", UiValue::I64(value));
        }

        let _ = s.store.drain_actions(&mut s.tree);
    }
}
fn studio(trace: &mut ChromeTraceRecorder) -> Report {
    let mut s = virtual_scene(STUDIO, 10_000, &[("preview", UiValue::I64(90))]);
    s.settle();
    let mut work = Scrub {
        origin: s.center(s.node("handle")),
        divider: s.center(s.node("divider")),
        number: s.node("number"),
        last: 90,
        changes: 0,
    };
    s.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, work.origin));
    s.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(2), work.divider));
    let mut gpu = Offscreen::new(SIZE, false).unwrap();
    let report = run("StudioDcc", trace, &mut s, &mut gpu, &mut work, Some(120));
    let width = s.tree.bounds(s.node("list")).unwrap().width;
    assert_eq!(work.changes, warmup() + samples(), "missed scrub updates");
    let mut details = s.details(&gpu);
    details["final_split_px"] = json!(width);
    details["model_rows"] = json!(10_000);
    details["scrub_updates_including_warmup"] = json!(work.changes);
    report.with_profile_details(details)
}
const SLOTS: usize = 128;
const CHANNELS: usize = 40;
struct Hud {
    slots: [NodeId; SLOTS],
    bars: [NodeId; CHANNELS],
    channels: [fret_core::PathId; CHANNELS],
    pool: DamageNumberPool,
}
impl Hud {
    fn spawn(&mut self, n: usize) {
        let event = DamageNumberEvent {
            amount: (100 + n % 9900) as f32,
            critical: n.is_multiple_of(5),
        };
        let motion = DamageNumberMotion {
            duration: 2.,
            drift: [10., -20.],
            arc_height: 12.,
        };
        let point = [
            24. + (n % 16) as f32 * 77.,
            260. + ((n / 16) % 8) as f32 * 66.,
        ];
        self.pool.spawn_at_evicting(event, motion, point).unwrap();
    }
}
impl Work for Hud {
    fn check(&mut self, s: &mut Scene, i: usize) {
        for (n, &bar) in self.bars.iter().enumerate() {
            let b = s.visible_box(bar);
            assert_eq!(
                b.width,
                ((i + 11 * n) % 100 + 1) as f32,
                "telemetry channel {n}"
            );
        }
        for (slot, &id) in self.slots.iter().enumerate() {
            let b = s.visible_box(id);
            let [x, y] = self.pool.project(slot).unwrap().offset;
            assert!(
                (b.x - x).abs() < 0.01 && (b.y - y).abs() < 0.01,
                "damage slot {slot} at {b:?} vs {x},{y}"
            );
        }
    }
    fn input(&mut self, s: &mut Scene, i: usize) {
        for (n, &path) in self.channels.iter().enumerate() {
            assert!(
                s.store
                    .set(path, UiValue::I64(((i + 11 * n) % 100 + 1) as i64))
            );
        }
    }
    fn controls(&mut self, s: &mut Scene, i: usize) {
        self.pool.tick(1. / 120.);
        self.spawn(SLOTS + i);
        for (slot, &id) in self.slots.iter().enumerate() {
            let p = self.pool.project(slot).unwrap();
            let mut buf = [0; 23];
            let label = format_damage_into(&mut buf, p.event);
            s.tree.set_text_decorative_fixed(id, label).unwrap();
            s.tree
                .set_paint_transform(id, Some(Affine2d::translation(p.offset)));
            s.tree.node_mut(id).unwrap().set_opacity(p.alpha).unwrap();
        }
    }
}
fn hud(trace: &mut ChromeTraceRecorder) -> Report {
    let mut source = String::from("@fret(1)\n");
    let names: Vec<_> = (0..CHANNELS).map(|n| format!("channel_{n}")).collect();
    for name in &names {
        writeln!(source, "extern readonly {name}: Int").unwrap();
    }
    source.push_str(
        r#"export component Main() {
        stack(w: 100vw, h: 100vh, color: #f7fcff, font_size: 15px) {
            col(anchor: .top_start, w: 100%, h: 220px, pad: 14px, gap: 4px, bg: #142435) {"#,
    );
    for (n, name) in names.iter().enumerate() {
        if n % 5 == 0 {
            source.push_str("row(w: 100%, h: 20px, gap: 12px) {");
        }
        writeln!(
            source,
            r#"row(w: 1fr, h: 20px, align_y: .center, gap: 8px) {{
            text(f"P{n:02}   {{{name}}}", w: 76px, h: 20px)
            frame(key: "bar-{n}", w: {name} * 1px, h: 8px, radius: 4px, bg: {name} < 25 ? #ff9050 : #57dbc5)
        }}"#
        )
        .unwrap();
        if n % 5 == 4 {
            source.push('}');
        }
    }
    source.push('}');
    for slot in 0..SLOTS {
        writeln!(source,r#"text("0", key: "damage-{slot}", anchor: .top_start, w: 70px, h: 24px, wrap: false, overflow: .clip, font_size: 16px, color: #ffdd86)"#).unwrap();
    }
    source.push_str("}}");
    let values: Vec<_> = names
        .iter()
        .map(|n| (n.as_str(), UiValue::I64(0)))
        .collect();
    let mut s = Scene::load(
        &compile_fretb(&source),
        &values,
        &[],
        &VirtualAdapters::default(),
    );
    let mut hud = Hud {
        channels: std::array::from_fn(|n| s.mount.extern_path_by_name(&names[n]).unwrap()),
        bars: std::array::from_fn(|n| s.node(&format!("bar-{n}"))),
        slots: std::array::from_fn(|n| s.node(&format!("damage-{n}"))),
        pool: DamageNumberPool::new(SLOTS),
    };
    for n in 0..SLOTS {
        hud.spawn(n);
    }
    s.settle();
    let mut gpu = Offscreen::new(SIZE, true).unwrap();
    let report = run("Hud120Hz", trace, &mut s, &mut gpu, &mut hud, Some(120));
    let profile = report.profile().unwrap();
    assert!(profile.gpu_metrics.glyph_instances >= ((CHANNELS + SLOTS) * 3) as u32);
    let mut details = s.details(&gpu);
    details["caller_scene"] = json!(true);
    details["telemetry_channels"] = json!(CHANNELS);
    details["damage_slots"] = json!(SLOTS);
    details["cpu_budget_ms"] = json!(1.0);
    details["cpu_p95_through_prepare_met"] =
        json!(profile.stage_breakdown.cpu_through_prepare.p95_ms <= 1.0);
    report.with_profile_details(details)
}
fn check_document(s: &Scene) {
    let columns = s.tree.children(s.node("document"));
    assert_eq!(columns.len(), 4);
    let mut right = 0.;
    for &id in columns {
        let col = s.visible_box(id);
        assert!(col.x >= right, "overlapping text column {col:?}");
        right = col.x + col.width;
        for size in [12, 14, 18, 22] {
            assert!(
                s.output.list.glyphs().iter().any(|g| g.key.glyph_id != 0
                    && g.key.size_px_q4 == size * 16
                    && col.contains(g.x, g.y)),
                "missing visible {size}px glyphs in {col:?}"
            );
        }
    }
}
fn document(reports: &mut Vec<Report>, trace: &mut ChromeTraceRecorder) {
    let mut source = String::from(
        r#"@fret(1)
export component Main() {
    row(key: "document", w: 100vw, h: 100vh, pad: 18px, gap: 20px, color: #deebfc, bg: #202e45) {"#,
    );
    for column in 0..4 {
        source.push_str("col(w: 1fr, h: 100%, gap: 8px) {");
        for i in 0..8 {
            let size = [22, 14, 18, 12][i % 4];
            writeln!(source,r#"text("Section {column}.{i} — Café № {i} • Δx ± 0.25 μm. Pack my box with five dozen liquor jugs. Résumé: naïve façade, Ångström, Zürich, £49.50 × 3 = £148.50.", w: 100%, wrap: true, font_size: {size}px)"#).unwrap();
        }
        source.push('}');
    }
    source.push_str("}}");
    let mut s = Scene::load(
        &compile_fretb(&source),
        &[],
        &[],
        &VirtualAdapters::default(),
    );
    let mut gpu = Offscreen::new(SIZE, false).unwrap();
    let cold = profile_with("ColdTextSpike.cold", 0, 1, None, trace, |i| {
        measure_stages(None, |stages| s.frame(&mut gpu, &mut (), i, stages))
    });
    check_document(&s);
    let profile = cold.profile().unwrap();
    assert!(profile.gpu_metrics.atlas_upload_bytes > 0);
    let first = profile.stage_breakdown.total.p50_ms;
    reports.push(cold.with_profile_details(s.details(&gpu)));
    let warm = run("ColdTextSpike.warm", trace, &mut s, &mut gpu, &mut (), None);
    let mut details = s.details(&gpu);
    check_document(&s);
    details["cold_minus_warm_median_ms"] =
        json!(first - warm.profile().unwrap().stage_breakdown.total.p50_ms);
    reports.push(warm.with_profile_details(details));
}
pub(super) fn run_all(reports: &mut Vec<Report>, trace: &mut ChromeTraceRecorder) {
    for (id, rows) in [("ParityList10k", 10_000), ("ParityList1m", 1_000_000)] {
        if wanted(id) || wanted("ParityList") {
            reports.push(list(id, rows, trace));
        }
    }
    if wanted("Hud120Hz") {
        reports.push(hud(trace));
    }
    if wanted("ColdTextSpike") {
        document(reports, trace);
    }
    if wanted("StudioDcc") {
        reports.push(studio(trace));
    }
}
