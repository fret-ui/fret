//! Native contract probe. The event loop must run on the process main thread.
use fret::{
    core::{NodeKind, NodeStyle, UiTree},
    host::{
        HostSession,
        session::{HostApp, HostCommand, HostConfig, HostEvent, HostEventProxy, HostedSurface},
    },
    render::{
        ProfileEvent::{Enter, Exit},
        ProfileSpan::{self, *},
        ProfilerSink, RecordingProfiler,
    },
};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

struct Probe {
    log: Arc<Mutex<RecordingProfiler>>,
    done: mpsc::Sender<()>,
}

impl ProfilerSink for Probe {
    fn enter(&mut self, span: ProfileSpan) {
        self.log.lock().unwrap().enter(span);
    }
    fn exit(&mut self, span: ProfileSpan) {
        self.log.lock().unwrap().exit(span);
        if span == Record {
            let _ = self.done.send(());
        }
    }
}

struct OneFrame(Option<mpsc::Receiver<()>>);
impl HostApp for OneFrame {
    fn ready(&mut self, proxy: HostEventProxy) {
        let done = self.0.take().unwrap();
        std::thread::spawn(move || {
            let _ = done.recv_timeout(Duration::from_secs(30));
            let _ = proxy.send_event(HostEvent::Commands(vec![HostCommand::Exit]));
        });
    }
}

fn main() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut session = HostSession::new(HostConfig::new("Fret frame probe", 160, 96), ui);
    let log = Arc::new(Mutex::new(RecordingProfiler::default()));
    let (done, frame) = mpsc::channel();
    session.set_profiler(Some(Box::new(Probe {
        log: log.clone(),
        done,
    })));
    session.run(OneFrame(Some(frame))).unwrap();

    let log = log.lock().unwrap();
    let mut spans = Vec::new();
    let (events, remainder) = log.events().as_chunks::<2>();
    for pair in events {
        let [Enter(start), Exit(end)] = pair else {
            panic!("unbalanced spans: {log:?}")
        };
        assert_eq!(start, end);
        spans.push(*start);
    }
    assert!(remainder.is_empty());
    // Native upload synchronization has its own Prepare before extraction.
    let first = spans
        .split_inclusive(|span| *span == Record)
        .next()
        .unwrap();
    assert_eq!(
        first,
        [Flush, Layout, Prepare, Layout, Extract, Prepare, Record]
    );
}
