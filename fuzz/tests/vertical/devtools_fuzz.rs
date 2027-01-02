use fret_fuzz::devtools_draft_parser;

/// Vertical soak sweep for `fret-devtools` Store drafts, PerfHistory, ProfilerFlameGraph,
/// LatencyHistogram, and InspectorSnapshot over byte-driven op streams.
pub(super) fn fuzz_devtools(stream: &[u8]) {
    if let Some(report) = devtools_draft_parser(stream) {
        assert!(report.draft_attempts >= 1);
        assert!(report.perf_frames >= 1);
        assert!(report.flame_ops >= 4);
        assert!(report.latency_samples >= 1);
        assert!(report.snapshot_marks <= 512);
    }
}
