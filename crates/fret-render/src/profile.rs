//! Optional, synchronous frame instrumentation. The sink owns timing and aggregation.

/// A unit of work on the calling thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProfileSpan {
    /// Publish pending changes and settle host actions.
    Flush,
    /// Solve layout and its feedback passes.
    Layout,
    /// Project the retained tree into drawing commands.
    Extract,
    /// Prepare renderer resources and uploads.
    Prepare,
    /// Encode drawing commands.
    Record,
    /// An application-defined scope.
    Custom(&'static str),
}

/// Receives balanced scope notifications. Implementations should never panic.
pub trait ProfilerSink: Send {
    /// Begins a scope.
    fn enter(&mut self, span: ProfileSpan);
    /// Ends the most recently entered scope.
    fn exit(&mut self, span: ProfileSpan);
}

/// Exits an optional profiling scope on drop, including on error and unwind.
#[must_use]
pub struct ProfileGuard<'a> {
    sink: Option<&'a mut dyn ProfilerSink>,
    span: ProfileSpan,
}

impl std::fmt::Debug for ProfileGuard<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileGuard")
            .field("span", &self.span)
            .field("enabled", &self.sink.is_some())
            .finish()
    }
}

impl<'a> ProfileGuard<'a> {
    /// Enters the scope immediately if a sink was supplied.
    #[inline]
    pub fn new(mut sink: Option<&'a mut dyn ProfilerSink>, span: ProfileSpan) -> Self {
        if let Some(sink) = &mut sink {
            sink.enter(span);
        }
        Self { sink, span }
    }

    /// Borrows the sink for a nested scope.
    pub fn sink(&mut self) -> Option<&mut dyn ProfilerSink> {
        self.sink
            .as_mut()
            .map(|sink| &mut **sink as &mut dyn ProfilerSink)
    }

    /// Closes this phase and begins its successor at a callback boundary.
    pub fn transition(&mut self, span: ProfileSpan) {
        if let Some(sink) = self.sink.take() {
            sink.exit(self.span);
            sink.enter(span);
            self.span = span;
            self.sink = Some(sink);
        }
    }
}

impl Drop for ProfileGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        if let Some(sink) = &mut self.sink {
            sink.exit(self.span);
        }
    }
}

/// A sink that discards all events.
#[derive(Debug, Default, Clone, Copy)]
#[non_exhaustive]
pub struct NoopProfiler;

impl ProfilerSink for NoopProfiler {
    fn enter(&mut self, _: ProfileSpan) {}
    fn exit(&mut self, _: ProfileSpan) {}
}

/// A single scope boundary in recording order.
/// Consumers must handle future event kinds.
///
/// ```compile_fail,E0004
/// use fret_render::ProfileEvent;
/// fn observe(event: ProfileEvent) {
///     match event {
///         ProfileEvent::Enter(_) | ProfileEvent::Exit(_) => {}
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProfileEvent {
    /// A scope opened.
    Enter(ProfileSpan),
    /// A scope closed.
    Exit(ProfileSpan),
}

/// An in-memory event log for tests and short captures.
#[derive(Debug, Default)]
pub struct RecordingProfiler {
    events: Vec<ProfileEvent>,
}

impl RecordingProfiler {
    /// Returns all events since the last clear.
    pub fn events(&self) -> &[ProfileEvent] {
        &self.events
    }
    /// Clears the recording while retaining its capacity.
    pub fn clear(&mut self) {
        self.events.clear();
    }
}

impl ProfilerSink for RecordingProfiler {
    fn enter(&mut self, span: ProfileSpan) {
        self.events.push(ProfileEvent::Enter(span));
    }
    fn exit(&mut self, span: ProfileSpan) {
        self.events.push(ProfileEvent::Exit(span));
    }
}

#[cfg(test)]
mod tests {
    use super::{ProfileEvent::*, ProfileSpan::*, *};

    #[test]
    fn nested_early_returns_and_unwind_close_in_reverse_order() {
        fn fail(sink: &mut dyn ProfilerSink) -> Result<(), ()> {
            let mut outer = ProfileGuard::new(Some(sink), Custom("frame"));
            let _inner = ProfileGuard::new(outer.sink(), Flush);
            Err(())?;
            Ok(())
        }
        let mut log = RecordingProfiler::default();
        assert!(fail(&mut log).is_err());
        assert_eq!(
            log.events(),
            [
                Enter(Custom("frame")),
                Enter(Flush),
                Exit(Flush),
                Exit(Custom("frame"))
            ]
        );
        log.clear();
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = ProfileGuard::new(Some(&mut log), Record);
                panic!("record failed");
            }))
            .is_err()
        );
        assert_eq!(log.events(), [Enter(Record), Exit(Record)]);
    }
}
