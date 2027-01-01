use super::*;
use cpu_time::ProcessTime;
use fret_bench::fret_support::set_path;
use fret_core::{PseudoState, UiAction, WakeDemand};
use std::{thread, time::Duration};

const APP: &str = r#"@fret(1)
extern readonly orders: List<Int>
action filter() = "filter"
action sort() = "sort"
skin Choice {
    bg: #22334b
    when .hover { bg: #365787 } else when .selected { bg: #225eb4 }
}
component Nav(label: String) {
    row(skin: Choice, hit: .opaque, h: 40px, w: 100%, pad_x: 14px, align_y: .center) { text(label) }
}
component Metric(label: String, amount: String) {
    col(w: 1fr, h: 76px, pad: 10px, gap: 4px, radius: 6px, bg: #233551) {
        text(label, color: #a3c4da)
        text(amount, font_size: 19px)
    }
}
export component Main() {
    row(w: 100vw, h: 100vh, bg: #111b2a, color: #eff6ff, font_size: 14px) {
        col(key: "nav", w: 144px, h: 100%, bg: #192638, gap: 4px, pad_y: 12px) {
            Nav(label: "Overview")
            Nav(label: "Orders")
            Nav(label: "Messages")
            Nav(label: "Products")
            Nav(label: "Customers")
            Nav(label: "Settings")
        }
        col(w: 1fr, h: 100%, pad: 12px, gap: 10px) {
            row(w: 100%, h: 36px, align_y: .center, gap: 12px) {
                text("Find orders")
                text_input(key: "search", w: 1fr, h: 36px, bg: #31425a, radius: 6px, pad: 6px)
            }
            row(key: "metrics", w: 100%, h: 76px, gap: 8px) {
                Metric(label: "Revenue", amount: "$84,120")
                Metric(label: "Returns", amount: "1.4%")
                Metric(label: "Shipped", amount: "2,816")
                Metric(label: "On time", amount: "98%")
            }
            row(h: 34px, gap: 6px, align_y: .center) {
                row(key: "filter", skin: Choice, w: 104px, h: 34px, align_x: .center, align_y: .center) {
                    on click => emit filter()
                    text("Open only")
                }
                row(key: "all", skin: Choice, w: 88px, h: 34px, align_x: .center, align_y: .center) {
                    on click => emit filter()
                    text("All orders")
                }
                row(key: "sort", skin: Choice, w: 104px, h: 34px, align_x: .center, align_y: .center) {
                    on click => emit sort()
                    text("Sort by ID")
                }
            }
            scroll_view(key: "table", axis: .y, w: 100%, h: 1fr) {
                for order in orders key order {
                    row(w: 100%, h: 72px, pad_x: 8px, gap: 12px, align_y: .center, skin: Choice, hit: .opaque) {
                        col(w: 96px) {
                            text(f"ID {order}")
                            text("Web store", color: #a3c4da)
                        }
                        row(w: 78px, h: 26px, radius: 12px, align_x: .center, align_y: .center, bg: order % 2 == 0 ? #176355 : #684320) {
                            text(order % 2 == 0 ? "Open" : "Sent")
                        }
                        text(f"Order {order} — Check delivery address and confirm the requested shipping date before dispatch.", w: 1fr, wrap: true, max_lines: 3)
                    }
                }
            }
        }
    }
}"#;
fn model(ids: impl Iterator<Item = usize>) -> UiValue {
    ids.map(|n| UiValue::I64(n as i64))
        .collect::<Vec<_>>()
        .into()
}
fn app(bytes: &[u8], n: usize) -> Scene {
    let mut s = Scene::load(
        bytes,
        &[("orders", model(0..n))],
        &["filter", "sort"],
        &VirtualAdapters::default(),
    );
    let nav = s.tree.children(s.node("nav"))[1];
    s.tree.set_pseudo_state(nav, PseudoState::SELECTED, true);
    s.tree
        .set_pseudo_state(s.node("all"), PseudoState::SELECTED, true);
    assert_eq!(s.tree.children(s.node("table")).len(), n);
    s
}
// Validate the actual shaped text before elision, including both labels on every card.
fn check_app(s: &mut Scene) -> f32 {
    let search = s.visible_box(s.node("search"));
    assert!(search.width > 200., "collapsed search {search:?}");
    let cards = s.tree.children(s.node("metrics"));
    assert_eq!(cards.len(), 4);
    for &card in cards {
        let panel = s.visible_box(card);
        let texts = s.tree.children(card);
        assert_eq!(texts.len(), 2);
        for &node in texts {
            let b = s.visible_box(node);
            let metrics = s.output.text.full_text_metrics(&s.tree, node).unwrap();
            let [width, height] = metrics.size();
            assert!(
                metrics.lines() == 1
                    && width > 0.
                    && width < panel.width
                    && width <= b.width + 0.01
                    && b.x >= panel.x
                    && b.x + width <= panel.x + panel.width
                    && b.y >= panel.y
                    && b.y + height <= panel.y + panel.height,
                "KPI overflow: {metrics:?} in {b:?}, card {panel:?}"
            );
        }
    }
    let table = s.node("table");
    let viewport = s.visible_box(table);
    assert_eq!(viewport.width, s.size[0] as f32 - 168.);
    let rows = s.tree.children(table);
    assert!(!rows.is_empty());
    for &row in rows {
        let b = s.tree.bounds(row).unwrap();
        assert_eq!(
            b.width, viewport.width,
            "order row {row:?} does not fill viewport"
        );
    }
    search.width
}
struct Interaction {
    mode: &'static str,
    n: usize,
    table: NodeId,
    search: NodeId,
    nav: NodeId,
    filter: NodeId,
    all: NodeId,
    sort: NodeId,
    expected: usize,
    last_hover: Option<NodeId>,
    peak_scroll: f32,
    search_widths: [Option<f32>; 2],
}
impl Work for Interaction {
    fn direction(&self, i: usize) -> Option<&'static str> {
        match self.mode {
            "click_filter" => Some(["shrink", "restore"][i % 2]),
            "resize" => Some(["down", "up"][i % 2]),
            _ => None,
        }
    }
    fn input(&mut self, s: &mut Scene, i: usize) {
        let even = i.is_multiple_of(2);
        match self.mode {
            "hover_nav" | "hover_row" => {
                let parent = if self.mode == "hover_nav" {
                    self.nav
                } else {
                    self.table
                };
                let id = s.tree.children(parent)[i % 6];
                let point = s.center(id);
                let prev = self.last_hover.map_or([0., 0.], |id| s.center(id));
                self.last_hover = Some(id);
                s.dispatch(
                    PointerPhase::Move([point[0] - prev[0], point[1] - prev[1]])
                        .at(PointerId::Mouse, point),
                );
            }
            "click_filter" => s.click(s.center(if even { self.filter } else { self.all })),
            "click_sort" => s.click(s.center(self.sort)),
            "key_type" => {
                let _ = s.tree.set_text_selection_utf16(self.search, [0, 1]);
                s.dispatch(InputEvent::TextCommit(if even { "1" } else { "2" }.into()));
            }
            "scroll_wheel" => s.dispatch(InputEvent::Wheel {
                id: PointerId::Mouse,
                delta: [
                    0.,
                    if (i / 16).is_multiple_of(2) {
                        64.
                    } else {
                        -64.
                    },
                ],
                modifiers: Default::default(),
                point: s.center(self.table),
            }),
            "resize" => {
                s.size = if even { [640, 480] } else { SIZE };
            }
            _ => unreachable!(),
        }
    }
    fn check(&mut self, s: &mut Scene, i: usize) {
        if self.mode == "resize" {
            assert_eq!(s.size, [[640, 480], SIZE][i % 2]);
            let width = check_app(s);
            self.search_widths[i % 2] = Some(width);
        }
    }
    fn controls(&mut self, s: &mut Scene, i: usize) {
        let even = i.is_multiple_of(2);
        let next = match self.mode {
            "click_filter" | "click_sort" => {
                let actions = s.store.drain_actions(&mut s.tree);
                let [UiAction::Trigger { action, .. }] = actions.as_slice() else {
                    panic!("missing click action: {actions:?}")
                };
                let name = s.store.action_interner().resolve(*action).unwrap();
                assert_eq!(Some(name), self.mode.strip_prefix("click_"));
                if name == "filter" {
                    s.tree
                        .set_pseudo_state(self.filter, PseudoState::SELECTED, even);
                    s.tree
                        .set_pseudo_state(self.all, PseudoState::SELECTED, !even);
                    self.expected = if even { self.n / 2 } else { self.n };
                    model((0..self.n).filter(|v| !even || v % 2 == 0))
                } else if even {
                    model((0..self.n).rev())
                } else {
                    model(0..self.n)
                }
            }
            "key_type" => {
                let _ = s.store.drain_actions(&mut s.tree);
                let content = s.tree.text_content(self.search).unwrap();
                let query = content.as_str();
                assert_eq!(query, if even { "1" } else { "2" });
                self.expected = 0;
                model(
                    (0..self.n)
                        .filter(|v| v.to_string().contains(query))
                        .inspect(|_| self.expected += 1),
                )
            }
            "scroll_wheel" => {
                let _ = s.tree.tick_animations(1. / 144.);
                self.peak_scroll = self.peak_scroll.max(s.tree.scroll_offset(self.table)[1]);
                return;
            }
            _ => return,
        };
        set_path(&mut s.store, "orders", next);
    }
}
fn startup(bytes: &[u8], trace: &mut ChromeTraceRecorder) -> Report {
    let mut state = None;
    let mut load_ms = 0.;
    let report = profile_with("ParityStartupIdle", 0, 1, None, trace, |_| {
        measure_stages(None, |stages| {
            let start = Instant::now();
            stages.setup.measure(|| {
                let scene = app(bytes, 30);
                load_ms = start.elapsed().as_secs_f64() * 1000.;
                state = Some((scene, Offscreen::new(SIZE, false).unwrap()));
            });
            let setup = start..Instant::now();
            let (s, gpu) = state.as_mut().unwrap();
            let (metrics, mut timeline) = s.frame(gpu, &mut (), 0, stages);
            timeline.setup = Some(setup);
            (metrics, timeline)
        })
    });
    let (s, gpu) = state.as_mut().unwrap();
    let wake = |ns| s.tree.surface_wake_demand(s.mount.root(), ns).demand();
    assert_eq!(wake(0), WakeDemand::Parked);
    let cpu = ProcessTime::now();
    let start = Instant::now();
    thread::sleep(Duration::from_secs(1));
    let elapsed = start.elapsed();
    let idle = cpu.elapsed();
    assert_eq!(wake(elapsed.as_nanos() as u64), WakeDemand::Parked);
    let mut details = s.details(gpu);
    details["bundle_mount_and_font_ms"] = json!(load_ms);
    details["idle_wall_seconds"] = json!(elapsed.as_secs_f64());
    details["idle_process_cpu_ms"] = json!(idle.as_secs_f64() * 1000.);
    details["idle_rss_bytes"] = json!(memory_stats::memory_stats().map(|m| m.physical_mem));
    details["wake_demand"] = json!(format!("{:?}", wake(0)));
    check_app(s);
    capture_if_requested(gpu, "ParityStartupIdle");
    report.with_profile_details(details)
}
macro_rules! app_cases {
    ($name:literal,$n:literal) => {
        (
            $name,
            $n,
            [
                ("hover_nav", concat!($name, ".hover_nav")),
                ("hover_row", concat!($name, ".hover_row")),
                ("click_filter", concat!($name, ".click_filter")),
                ("click_sort", concat!($name, ".click_sort")),
                ("key_type", concat!($name, ".key_type")),
                ("scroll_wheel", concat!($name, ".scroll_wheel")),
                ("resize", concat!($name, ".resize")),
            ],
        )
    };
}
pub(super) fn run_all(reports: &mut Vec<Report>, trace: &mut ChromeTraceRecorder) {
    let bytes = std::cell::LazyCell::new(|| compile_fretb(APP));
    if wanted("ParityStartupIdle") {
        reports.push(startup(&bytes, trace));
    }
    let mut target = None;
    for (family, n, ids) in [
        app_cases!("ParityApp30", 30),
        app_cases!("ParityApp300", 300),
        app_cases!("ParityApp1000", 1000),
        app_cases!("ParityApp3000", 3000),
    ] {
        for (mode, id) in ids {
            if !(wanted("ParityApp") || wanted(family) || wanted(id)) {
                continue;
            }
            let gpu = target.get_or_insert_with(|| Offscreen::new(SIZE, false).unwrap());
            let mut s = app(&bytes, n);
            s.settle();
            let mut interaction = Interaction {
                mode,
                n,
                table: s.node("table"),
                search: s.node("search"),
                nav: s.node("nav"),
                filter: s.node("filter"),
                all: s.node("all"),
                sort: s.node("sort"),
                expected: n,
                last_hover: None,
                peak_scroll: 0.,
                search_widths: [None, Some(check_app(&mut s))],
            };
            if mode == "key_type" {
                s.click(s.center(interaction.search));
                s.settle();
            }
            let report = run(
                id,
                trace,
                &mut s,
                gpu,
                &mut interaction,
                (mode == "scroll_wheel").then_some(144),
            );
            check_app(&mut s);
            let rows = s.tree.children(interaction.table);
            assert_eq!(rows.len(), interaction.expected);
            if mode == "click_sort" {
                let label = s.tree.children(s.tree.children(rows[0])[0])[0];
                assert_eq!(
                    s.tree.text_content(label).unwrap().as_str(),
                    format!(
                        "ID {}",
                        if (warmup() + samples()).is_multiple_of(2) {
                            0
                        } else {
                            n - 1
                        }
                    )
                );
            }
            if let Some(node) = interaction.last_hover {
                assert_eq!(
                    s.tree.style(node).unwrap().background,
                    fret_render::Color::from_srgb8(54, 87, 135, 255)
                );
            }
            let mut details = s.details(gpu);
            if mode == "scroll_wheel" {
                assert!(interaction.peak_scroll > 0.);
                details["peak_offset_px"] = json!(interaction.peak_scroll);
            }
            if mode == "resize" {
                let [small, large] = interaction.search_widths.map(Option::unwrap);
                assert!((large - small - 640.).abs() < 0.01);
                details["search_widths_px"] = json!([small, large]);
                details["size_endpoints_px"] = json!([[640, 480], SIZE]);
            }
            details["model_rows"] = json!(n);
            details["live_rows"] = json!(rows.len());
            reports.push(report.with_profile_details(details));
        }
    }
}
