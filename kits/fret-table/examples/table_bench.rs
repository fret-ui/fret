#![forbid(unsafe_code)]
//! Run in release mode with --rows 10000,100000,1000000 --frames 1000 --rebuilds 6.
//! CSV uses nearest-rank microseconds and mean allocations per sampled frame.
//! Memory estimates are current-thread heap deltas for table construction (including
//! source data) and subsequent projection, excluding the UI tree and window outputs.
use allocation_counter::{AllocationInfo, measure};
use fret_core::{
    UiTree, UiValue,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{DataStore, blueprint::parse_blueprint_with_tags, patch::MountOptions};
use fret_table::{
    ColumnDef, ColumnGroup, ColumnGroupChild, DATA_TABLE_TAG, Filter, Row, SortColumn,
    SortDirection, Table, TableRowKey, TableWindowBuffers, Tables, WindowRequest,
    gridloom_core::FrameBuffers,
};
use std::{hint::black_box, time::Instant};

#[derive(Default)]
struct Samples {
    times: Vec<u128>,
    allocations: u64,
    bytes: u64,
}
impl Samples {
    fn record<T>(&mut self, action: impl FnOnce() -> T) -> (T, AllocationInfo) {
        let mut result = None;
        let mut nanos = 0;
        let info = measure(|| {
            let start = Instant::now();
            result = Some(black_box(action()));
            nanos = start.elapsed().as_nanos();
        });
        self.times.push(nanos);
        self.allocations += info.count_total;
        self.bytes += info.bytes_total;
        (result.unwrap(), info)
    }
    fn report(mut self, label: &str, stage: &str, resident: i64, peak: u64) {
        self.times.sort_unstable();
        let n = self.times.len();
        let us = |p: usize| self.times[(n * p).div_ceil(100) - 1] as f64 / 1000.;
        println!(
            "{label},{stage},{n},{:.3},{:.3},{:.3},{:.6},{:.6},{resident},{peak}",
            us(50),
            us(95),
            us(99),
            self.allocations as f64 / n as f64,
            self.bytes as f64 / n as f64
        );
    }
}
fn dataset(n: usize, grouped: bool) -> Table {
    let mut table = Table::new(
        ["batch", "score", "active"]
            .map(|k| ColumnDef::new(k, 160.))
            .into(),
    )
    .unwrap();
    table
        .set_column_groups(vec![ColumnGroup {
            key: "metrics".into(),
            label: "Metrics".into(),
            children: ["score", "active"]
                .map(|k| ColumnGroupChild::Leaf(k.into()))
                .into(),
        }])
        .unwrap();
    if grouped {
        table.set_group_by(Some("batch".into()));
    }
    let rows = (0..n)
        .map(|i| {
            let mut row = Row::new(format!("item{i}"));
            if grouped && i % 10 == 0 && i + 1 < n {
                table.set_expanded(TableRowKey::Data(row.key.clone()), true);
            } else if grouped && i % 10 == 1 {
                row.parent = Some(format!("item{}", i - 1).into());
            }
            row.cells
                .insert("batch".into(), UiValue::I64((i / 500) as i64));
            row.cells
                .insert("score".into(), UiValue::I64(((i * 7919) % n) as i64));
            row.cells.insert("active".into(), UiValue::Bool(i % 3 != 0));
            row
        })
        .collect();
    table.set_rows(rows).unwrap();
    table
}
fn run(n: usize, grouped: bool, frames: usize, rebuilds: usize) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let tags = [DATA_TABLE_TAG];
    let mounted = parse_blueprint_with_tags(
        r#"@fret(1)
component View() wraps headless::DataTable {
    scroll_view(w: 480px, h: 240px, axis: .y) {}
}
export component Main() { View() }
"#,
        &tags,
    )
    .unwrap()
    .compile(&tags)
    .unwrap()
    .mount(
        &mut tree,
        &mut store,
        "Main",
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut tables = Tables::default();
    let delta = mounted.take_delta(&mut store);
    tables.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    let state = tables.get_mut(tree.children(mounted.root())[0]).unwrap();
    let mut data = None;
    let setup = measure(|| data = Some(dataset(n, grouped)));
    state.table = data.unwrap();
    let mut resident = setup.bytes_current;
    let mut peak = setup.bytes_max;
    let group = grouped.then(|| state.table.row_order()[0].key.clone());
    let mut buffers = FrameBuffers::default();
    let mut scratch = TableWindowBuffers::default();
    let shape = if grouped { "tree" } else { "flat" };
    for workload in ["idle", "pixel", "row", "sort", "filter", "group"] {
        if workload == "group" && !grouped {
            continue;
        }
        let steady = matches!(workload, "idle" | "pixel" | "row");
        let warm = if steady { 24 } else { 2 };
        let count = if steady { frames } else { rebuilds };
        let mut samples: [Samples; 5] = Default::default();
        for i in 0..warm + count {
            if i == warm {
                samples = Default::default();
            }
            let [projection, owned, reuse, binding, layout] = &mut samples;
            let offset = match workload {
                "pixel" => (i % 23) as f64,
                "row" => (i % (n / 2).max(1) * 24) as f64,
                _ => 0.,
            };
            let request = WindowRequest {
                viewport: [480., 240.],
                scroll: [0., 97. + offset],
                overscan: [0, 2],
                sticky_groups: grouped,
                ..Default::default()
            };
            let (frame, info) = projection.record(|| {
                let on = i % 2 == 0;
                match workload {
                    "sort" => state.table.set_sort(if on {
                        vec![SortColumn {
                            column: "score".into(),
                            direction: SortDirection::Descending,
                        }]
                    } else {
                        vec![]
                    }),
                    "filter" => state.table.set_filters(if on {
                        vec![Filter::Equals {
                            column: "active".into(),
                            value: UiValue::Bool(true),
                        }]
                    } else {
                        vec![]
                    }),
                    "group" => assert!(state.table.set_expanded(group.clone().unwrap(), !on)),
                    _ => (),
                }
                state.table.project_window(request, &mut buffers)
            });
            peak = peak.max(resident as u64 + info.bytes_max);
            resident += info.bytes_current;
            let (snapshot, _) = owned.record(|| frame.window());
            let (window, _) = reuse.record(|| frame.window_into(&mut scratch));
            assert_eq!(&snapshot, window);
            binding.record(|| state.reconcile_nodes(&mut tree, window, |_, _| {}).unwrap());
            layout.record(|| tree.layout(LayoutPass::new(ViewportMetrics::new([480., 240.]))));
        }
        let label = format!("{n},{shape},{workload}");
        for (sample, stage) in samples
            .into_iter()
            .zip(["project", "owned", "reuse", "bind", "layout"])
        {
            sample.report(&label, stage, resident, peak);
        }
    }
}
fn main() {
    let mut args = std::env::args().skip(1);
    let mut rows = vec![10_000];
    let mut frames = 100;
    let mut rebuilds = 6;
    while let Some(flag) = args.next() {
        let value = args.next().expect("expected a value after each flag");
        match flag.as_str() {
            "--rows" => rows = value.split(',').map(|v| v.parse().unwrap()).collect(),
            "--frames" => frames = value.parse().unwrap(),
            "--rebuilds" => rebuilds = value.parse().unwrap(),
            _ => panic!("expected --rows, --frames or --rebuilds"),
        }
    }
    assert!(frames > 0 && rebuilds > 0 && rows.iter().all(|&n| n > 0));
    println!(
        "rows,shape,workload,stage,frames,p50_us,p95_us,p99_us,allocations_per_frame,bytes_per_frame,resident_bytes,peak_bytes"
    );
    for n in rows {
        for grouped in [false, true] {
            run(n, grouped, frames, rebuilds);
        }
    }
}
