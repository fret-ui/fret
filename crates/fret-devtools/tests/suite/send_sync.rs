use fret_devtools::{
    DevTools, EventTap, FastPathAttribution, LatencyHistogram, PerfHistory, ProfilerFlameGraph,
    workbench::{
        inspector::{InspectorSession, InspectorSnapshot},
        mock::AutoMock,
    },
};

#[test]
fn retained_runtime_types_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DevTools>();
    assert_send_sync::<InspectorSnapshot>();
    assert_send_sync::<InspectorSession>();
    assert_send_sync::<AutoMock>();
    assert_send_sync::<PerfHistory>();
    assert_send_sync::<ProfilerFlameGraph>();
    assert_send_sync::<LatencyHistogram>();
    assert_send_sync::<FastPathAttribution>();
    assert_send_sync::<EventTap>();
}
