#[test]
fn profiler_recording_and_chart_interaction_reuse_storage() {
    use fret_devtools::{
        FrameHistoryBarChart, PerfHistory, ProfilerFlameGraph, TimingDevice, TimingSeries,
        TimingStage,
    };
    use std::{hint::black_box, num::NonZeroUsize, time::Duration};
    let capacity = NonZeroUsize::new(32).unwrap();
    let mut history = PerfHistory::new(capacity);
    let mut graph = ProfilerFlameGraph::new(capacity);
    let series = TimingSeries {
        stage: TimingStage::Layout,
        device: TimingDevice::Cpu,
    };
    let budgets = [8333, 16667, 33333].map(Duration::from_micros);
    let stats = allocation_counter::measure(|| {
        for frame in 0..128 {
            history.record_stage(frame, series.stage, series.device, budgets[1]);
            let chart = FrameHistoryBarChart::new(&history, series, &budgets);
            chart.bars().for_each(|bar| {
                black_box(bar);
            });
            black_box(chart.lines().last());
            black_box(chart.hit_test(0.5));
            assert!(graph.load_frame(&history, frame, series.device));
            let parent = graph.hit_test(0., 0).unwrap().id();
            graph
                .push(series, Duration::ZERO..budgets[0], Some(parent))
                .unwrap();
            graph.zoom(budgets[0], 0.5);
            graph.pan_nanos(-100);
            black_box(graph.select_at(0.1, 1).unwrap());
        }
    });
    assert_eq!(stats.count_total, 0);
    let chart = FrameHistoryBarChart::new(&history, series, &budgets);
    black_box(chart.studio_view());
    black_box(graph.studio_view());
    black_box(graph.studio_view_with_stage_ids());
    let publish = allocation_counter::measure(|| {
        for _ in 0..128 {
            black_box(chart.studio_view());
            black_box(graph.studio_view());
            black_box(graph.studio_view_with_stage_ids());
        }
    });
    assert_eq!(publish.count_total, 0);
}
