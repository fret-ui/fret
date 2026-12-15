//! Platform-independent state for native window adapters.
use fret_core::{ImeQuery, NodeId};
use fret_render::Rect;
use std::time::{Duration, Instant};

/// Pointer baselines (including capture state) and modifiers share a focus lifetime.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct NativeInputFocusState<M, P> {
    pub modifiers: M,
    pub cursor: P,
}
impl<M: Default, P: Default> NativeInputFocusState<M, P> {
    pub fn focus(&mut self, focused: bool) {
        if !focused {
            *self = Self::default();
        }
    }
}

#[derive(Debug, Default)]
pub struct VisibilityScheduler {
    occluded: bool,
}
impl VisibilityScheduler {
    pub fn set_occluded(&mut self, value: bool) {
        self.occluded = value;
    }
    pub fn drawable(&self, pixels: [u32; 2], minimized: bool) -> bool {
        !self.occluded && !minimized && !pixels.contains(&0)
    }
}

/// Keep a clipped editor's session alive without publishing a bogus rectangle.
#[derive(Debug, Default)]
pub struct ImeWindowAdapter {
    owner: Option<NodeId>,
    area: Option<Rect>,
    retry: Option<Instant>,
}
impl ImeWindowAdapter {
    pub fn owns(&self, query: Option<&ImeQuery>) -> bool {
        query.is_some_and(|q| self.owner == Some(q.node))
    }
    pub fn retry(&self) -> Option<Instant> {
        self.retry
    }
    pub fn sync(
        &mut self,
        now: Instant,
        query: Option<&ImeQuery>,
        mut send: impl FnMut(Option<Rect>) -> bool,
    ) {
        let desired = query.map(|q| q.node);
        if self.owner != desired && self.owner.is_some() {
            self.retry = None;
        }
        if self.retry.is_some_and(|t| now < t) {
            return;
        }
        self.retry = None;
        if self.area.is_some() && (self.owner.is_none() || self.owner != desired) {
            self.owner = None;
            if !send(None) {
                self.retry = Some(now + Duration::from_millis(100));
                return;
            }
            self.area = None;
        }
        if let Some(q) = query
            && !q.clipped
            && self.area != Some(q.cursor_area)
        {
            if send(Some(q.cursor_area)) {
                self.owner = desired;
                self.area = Some(q.cursor_area);
            } else {
                self.retry = Some(now + Duration::from_millis(100));
            }
        }
    }
}

#[test]
fn losing_focus_discards_pointer_and_modifiers_and_visibility_gates_frames() {
    let mut input = NativeInputFocusState {
        modifiers: true,
        cursor: Some([1, 2]),
    };
    input.focus(false);
    assert!(!input.modifiers && input.cursor.is_none());
    let mut schedule = VisibilityScheduler::default();
    assert!(!schedule.drawable([0, 10], false));
    schedule.set_occluded(true);
    assert!(!schedule.drawable([10, 10], false));
    schedule.set_occluded(false);
    assert!(schedule.drawable([10, 10], false));
}

#[test]
fn ime_retries_only_due_requests_and_preserves_clipped_ownership() {
    let mut ime = ImeWindowAdapter::default();
    let mut query = ImeQuery {
        node: NodeId::default(),
        purpose: fret_core::ImePurpose::Search,
        cursor_area: Rect::new(1., 2., 3., 4.),
        clipped: false,
        marked_range_utf16: None,
    };
    let now = Instant::now();
    ime.sync(now, Some(&query), |_| false);
    assert!(!ime.owns(Some(&query)));
    let retry = ime.retry().unwrap();
    assert!(retry > now);
    ime.sync(now, Some(&query), |_| panic!("early retry"));
    ime.sync(retry, Some(&query), |area| area == Some(query.cursor_area));
    assert!(ime.owns(Some(&query)));
    query.clipped = true;
    query.cursor_area = Rect::default();
    ime.sync(retry, Some(&query), |_| panic!("clipped cursor"));
    assert!(ime.owns(Some(&query)));
    ime.sync(retry, None, |area| area.is_none());
    assert!(!ime.owns(Some(&query)));
}
