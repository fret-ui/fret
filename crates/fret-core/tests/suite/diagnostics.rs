use fret_core::{FrameDiagnosticRecord, FrameDiagnosticSink, FrameStage, TreeId, UiTree};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, OnceLock, Weak},
};

const EXPECTED_RECORD_LIMIT: usize = 1024;

#[derive(Debug, PartialEq, Eq)]
struct StageBatch(TreeId, u64, FrameStage, Vec<FrameDiagnosticRecord>, u64);

#[derive(Default)]
struct RecordingSink(Mutex<Vec<StageBatch>>);

impl FrameDiagnosticSink for RecordingSink {
    fn on_stage_boundary_with_dropped(
        &self,
        tree: TreeId,
        epoch: u64,
        stage: FrameStage,
        records: &[FrameDiagnosticRecord],
        dropped: u64,
    ) {
        self.0
            .lock()
            .unwrap()
            .push(StageBatch(tree, epoch, stage, records.to_vec(), dropped));
    }
}

fn publication(batch_id: u64) -> FrameDiagnosticRecord {
    FrameDiagnosticRecord::PublicationBatch {
        batch_id,
        committed: true,
        rejected_mounts: 0,
    }
}

#[test]
fn diagnostics_are_opt_in_and_bounded_per_flush() {
    let mut tree = UiTree::new();
    assert!(tree.diagnostic_sink().is_none());
    let disabled = allocation_counter::measure(|| {
        tree.record_diagnostic(publication(0));
        tree.flush_diagnostics(1, FrameStage::Publication);
    });
    assert_eq!(disabled.count_total, 0);

    let sink = Arc::new(RecordingSink::default());
    tree.set_diagnostic_sink(Some(sink.clone()));
    assert!(tree.diagnostic_sink().is_some());
    tree.flush_diagnostics(1, FrameStage::InputArbitration);
    let limit = EXPECTED_RECORD_LIMIT as u64;
    for batch in 0..limit + 3 {
        tree.record_diagnostic(publication(batch));
    }
    assert_eq!(sink.0.lock().unwrap().len(), 1);
    tree.flush_diagnostics(1, FrameStage::Publication);
    tree.record_diagnostic(publication(42));
    tree.flush_diagnostics(1, FrameStage::LayoutAndMotion);
    tree.flush_diagnostics(2, FrameStage::Publication);
    tree.set_diagnostic_sink(None);
    tree.flush_diagnostics(3, FrameStage::Publication);

    let id = tree.id();
    assert_eq!(
        *sink.0.lock().unwrap(),
        [
            StageBatch(id, 1, FrameStage::InputArbitration, vec![], 0),
            StageBatch(
                id,
                1,
                FrameStage::Publication,
                (0..limit).map(publication).collect(),
                3,
            ),
            StageBatch(id, 1, FrameStage::LayoutAndMotion, vec![publication(42)], 0),
            StageBatch(id, 2, FrameStage::Publication, vec![], 0),
        ]
    );
}

#[test]
fn diagnostics_reuse_capacity_after_saturation_and_a_callback_panic() {
    struct PanicOnce(Mutex<bool>);

    impl FrameDiagnosticSink for PanicOnce {
        fn on_stage_boundary(
            &self,
            _: TreeId,
            _: u64,
            _: FrameStage,
            records: &[FrameDiagnosticRecord],
        ) {
            assert_eq!(records.len(), EXPECTED_RECORD_LIMIT);
            let should_panic = std::mem::take(&mut *self.0.lock().unwrap());
            assert!(!should_panic, "application sink failure");
        }
    }

    let mut tree = UiTree::new();
    tree.set_diagnostic_sink(Some(Arc::new(PanicOnce(Mutex::new(true)))));
    let populate = |tree: &mut UiTree| {
        for serial in 0..EXPECTED_RECORD_LIMIT as u64 + 10 {
            tree.record_diagnostic(publication(serial));
        }
    };
    populate(&mut tree);
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            tree.flush_diagnostics(1, FrameStage::Publication);
        }))
        .is_err()
    );
    let warmed = allocation_counter::measure(|| {
        for epoch in [2, 3] {
            populate(&mut tree);
            tree.flush_diagnostics(epoch, FrameStage::Publication);
        }
    });
    assert_eq!(warmed.count_total, 0);
}

#[test]
fn diagnostics_allow_reentry_and_discard_a_batch_before_a_sink_panic() {
    #[derive(Default)]
    struct ReentrantSink {
        tree: OnceLock<Weak<UiTree>>,
        received: RecordingSink,
    }

    impl FrameDiagnosticSink for ReentrantSink {
        fn on_stage_boundary(
            &self,
            tree: TreeId,
            epoch: u64,
            stage: FrameStage,
            records: &[FrameDiagnosticRecord],
        ) {
            self.received
                .on_stage_boundary_with_dropped(tree, epoch, stage, records, 0);
            if epoch == 1 && stage == FrameStage::Publication {
                self.tree
                    .get()
                    .unwrap()
                    .upgrade()
                    .unwrap()
                    .flush_diagnostics(epoch, FrameStage::LayoutAndMotion);
                panic!("diagnostic sink failure");
            }
        }
    }

    let mut tree = UiTree::new();
    let sink = Arc::new(ReentrantSink::default());
    tree.set_diagnostic_sink(Some(sink.clone()));
    tree.record_diagnostic(publication(1));
    let tree = Arc::new(tree);
    sink.tree.set(Arc::downgrade(&tree)).unwrap();
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            tree.flush_diagnostics(1, FrameStage::Publication);
        }))
        .is_err()
    );

    let mut tree = Arc::try_unwrap(tree).unwrap();
    tree.record_diagnostic(publication(2));
    tree.flush_diagnostics(2, FrameStage::Publication);
    let id = tree.id();
    assert_eq!(
        *sink.received.0.lock().unwrap(),
        [
            StageBatch(id, 1, FrameStage::Publication, vec![publication(1)], 0),
            StageBatch(id, 1, FrameStage::LayoutAndMotion, vec![], 0),
            StageBatch(id, 2, FrameStage::Publication, vec![publication(2)], 0),
        ]
    );
}

#[test]
fn both_trace_queues_keep_only_the_latest_bounded_history() {
    use fret_core::{
        InputDeviceId, InputEvent, KeyCode, KeyStroke, NodeKind, NodeStyle, PointerDispatchOptions,
        SeatId,
    };

    const TRACE_CAPACITY: usize = 512;
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let subscription = tree.subscribe_routing_trace(root, root);
    tree.enable_routing_trace(true);
    for index in 0..TRACE_CAPACITY + 40 {
        let seat = SeatId(index as u32);
        let device = InputDeviceId(index as u64 + 1);
        tree.set_pointer_device_seat(device, seat);
        let _ = tree.dispatch_with_pointer_options(
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Function(2), Default::default()),
                repeat: false,
            },
            Default::default(),
            PointerDispatchOptions {
                device: Some(device),
                ..Default::default()
            },
        );
    }
    let trace = tree.take_routing_trace().unwrap().into_entries();
    assert_eq!(trace.len(), TRACE_CAPACITY);
    assert_eq!(trace[0].seat, SeatId(40));
    assert_eq!(
        trace[TRACE_CAPACITY - 1].seat,
        SeatId((TRACE_CAPACITY + 39) as u32)
    );
    assert_eq!(subscription.drain(), trace);
}

#[test]
fn profiled_layout_and_extraction_are_balanced_and_allocate_nothing_when_disabled() {
    use fret_core::{
        NodeKind, NodeStyle,
        layout::{LayoutPass, ViewportMetrics},
        paint::{PaintCache, extract_profiled},
        text::TextLayoutCache,
    };
    use fret_render::{DrawList, ProfileEvent::*, ProfileSpan::*, ProfilerSink, RecordingProfiler};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    let mut list = DrawList::new();
    let mut frame = |mut sink: Option<&mut dyn ProfilerSink>| {
        tree.layout_profiled(
            LayoutPass::new(ViewportMetrics::new([80.; 2])),
            sink.as_mut().map(|s| &mut **s as &mut dyn ProfilerSink),
        );
        extract_profiled(&tree, root, &mut text, &mut paint, 1., &mut list, sink);
    };
    let mut log = RecordingProfiler::default();
    frame(Some(&mut log));
    assert_eq!(
        log.events(),
        [Enter(Layout), Exit(Layout), Enter(Extract), Exit(Extract)]
    );
    frame(None);
    let measured = allocation_counter::measure(|| {
        for _ in 0..100 {
            frame(std::hint::black_box(None));
        }
    });
    assert_eq!(measured.count_total, 0);
}
