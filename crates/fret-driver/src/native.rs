//! Platform-independent state for native window adapters.
use fret_core::{ImePurpose, ImeQuery, OccupantId, SeatId, UiTree};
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

/// Identifies one focus and composition lifetime, including rebinds to the same node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ImeOwner {
    editor: OccupantId,
    focus_revision: u64,
    epoch: u64,
}

impl ImeOwner {
    fn current(tree: &UiTree, query: Option<&ImeQuery>) -> Option<Self> {
        let query = query
            .filter(|q| q.purpose != ImePurpose::Password && tree.focused() == Some(q.node))?;
        Some(Self {
            editor: tree.occupant_id(query.node)?,
            focus_revision: tree.focus_revision_for_seat(SeatId::PRIMARY),
            epoch: tree.text_ime_epoch(query.node)?,
        })
    }
}

/// Native callbacks that affect the input context or carry composition text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeWindowEvent {
    Enabled,
    Disabled,
    Preedit,
    Commit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ImeState {
    #[default]
    Idle,
    AwaitingEnable,
    Active,
    Disabled {
        allow_commit: bool,
    },
    PendingDisable,
    Draining,
}

/// Keep clipped compositions alive and drain retired native input contexts between owners.
#[derive(Debug, Default)]
pub struct ImeWindowAdapter {
    owner: Option<ImeOwner>,
    area: Option<Rect>,
    retry: Option<Instant>,
    state: ImeState,
}
impl ImeWindowAdapter {
    pub fn owns(&self, tree: &UiTree, query: Option<&ImeQuery>) -> bool {
        self.owner.is_some() && self.owner == ImeOwner::current(tree, query)
    }

    /// Admit callbacks only for the current editor after native enable acknowledgment.
    pub fn admit(
        &mut self,
        tree: &UiTree,
        query: Option<&ImeQuery>,
        event: ImeWindowEvent,
    ) -> bool {
        if !self.owns(tree, query) {
            return false;
        }
        use ImeWindowEvent::*;
        self.state = match (self.state, event) {
            (ImeState::AwaitingEnable | ImeState::Active | ImeState::Disabled { .. }, Enabled)
            | (ImeState::Active, Preedit | Commit) => ImeState::Active,
            (ImeState::Active, Disabled) => {
                self.area = None;
                ImeState::Disabled { allow_commit: true }
            }
            (ImeState::Disabled { allow_commit: true }, Commit) => ImeState::Disabled {
                allow_commit: false,
            },
            _ => return false,
        };
        true
    }

    /// Release the disable barrier at the end of a native event batch.
    pub fn finish_event_batch(&mut self) -> bool {
        if self.state != ImeState::Draining {
            return false;
        }
        self.state = ImeState::Idle;
        true
    }
    pub fn retry(&self) -> Option<Instant> {
        self.retry
    }
    pub fn sync(
        &mut self,
        now: Instant,
        tree: &UiTree,
        query: Option<&ImeQuery>,
        mut send: impl FnMut(Option<Rect>) -> bool,
    ) {
        let desired = ImeOwner::current(tree, query);
        if self.owner != desired && self.owner.take().is_some() {
            self.retry = None;
            self.area = None;
            self.state = ImeState::PendingDisable;
        } else if desired.is_none() && self.state == ImeState::Idle {
            self.retry = None;
        }
        if self.retry.is_some_and(|t| now < t) {
            return;
        }
        self.retry = None;
        if self.state == ImeState::PendingDisable {
            if send(None) {
                self.state = ImeState::Draining;
            } else {
                self.retry = Some(now + Duration::from_millis(100));
            }
            return;
        }
        if self.state == ImeState::Draining {
            return;
        }
        if let Some(q) = query
            && desired.is_some()
            && !q.clipped
            && self.area != Some(q.cursor_area)
        {
            if send(Some(q.cursor_area)) {
                if self.owner.is_none() {
                    self.state = ImeState::AwaitingEnable;
                }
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
    let mut tree = UiTree::new();
    let mut query = ime_editor(&mut tree);
    tree.set_focus(Some(query.node));
    assert_eq!(tree.focused(), Some(query.node));
    let now = Instant::now();
    ime.sync(now, &tree, Some(&query), |_| false);
    assert!(!ime.owns(&tree, Some(&query)));
    let retry = ime.retry().unwrap();
    assert!(retry > now);
    ime.sync(now, &tree, Some(&query), |_| panic!("early retry"));
    ime.sync(retry, &tree, Some(&query), |area| {
        area == Some(query.cursor_area)
    });
    assert!(ime.owns(&tree, Some(&query)));
    query.clipped = true;
    query.cursor_area = Rect::default();
    ime.sync(retry, &tree, Some(&query), |_| panic!("clipped cursor"));
    assert!(ime.owns(&tree, Some(&query)));
    ime.sync(retry, &tree, None, |area| area.is_none());
    assert!(!ime.owns(&tree, Some(&query)));
}

#[cfg(test)]
fn ime_editor(tree: &mut UiTree) -> ImeQuery {
    let node = tree.spawn(
        fret_core::NodeKind::Text("".into()),
        fret_core::NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
    );
    tree.set_text_input(node, Some(Default::default()));
    ImeQuery {
        node,
        purpose: ImePurpose::Search,
        cursor_area: Rect::new(1., 2., 3., 4.),
        clipped: false,
        marked_range_utf16: None,
    }
}

#[test]
fn ime_drains_delayed_commit_and_disabled_before_switching_or_rebinding() {
    use ImeWindowEvent::*;
    for rebind in [false, true] {
        let mut tree = UiTree::new();
        let a = ime_editor(&mut tree);
        let b = if rebind {
            a.clone()
        } else {
            ime_editor(&mut tree)
        };
        tree.set_focus(Some(a.node));
        assert_eq!(tree.focused(), Some(a.node));
        let now = Instant::now();
        let mut ime = ImeWindowAdapter::default();
        ime.sync(now, &tree, Some(&a), |area| area == Some(a.cursor_area));
        assert!(ime.admit(&tree, Some(&a), Enabled));
        assert!(ime.admit(&tree, Some(&a), Preedit));
        if rebind {
            tree.retire_occupant(a.node).unwrap();
            tree.set_text_editing(a.node, true);
        } else {
            tree.set_focus(Some(b.node));
            assert_eq!(tree.focused(), Some(b.node));
        }
        assert!(!ime.admit(&tree, Some(&b), Commit));
        ime.sync(now, &tree, Some(&b), |area| {
            assert!(area.is_none());
            false
        });
        assert!(!ime.finish_event_batch());
        let due = ime.retry().unwrap();
        ime.sync(due, &tree, Some(&b), |area| area.is_none());
        ime.sync(due, &tree, Some(&b), |_| {
            panic!("enabled within disable batch")
        });
        for delayed in [Commit, Disabled, Enabled] {
            assert!(!ime.admit(&tree, Some(&b), delayed));
        }
        assert!(ime.finish_event_batch());
        ime.sync(due, &tree, Some(&b), |area| area == Some(b.cursor_area));
        assert!(!ime.admit(&tree, Some(&b), Commit));
        assert!(!ime.admit(&tree, Some(&b), Disabled));
        assert!(ime.owns(&tree, Some(&b)));
        assert!(ime.admit(&tree, Some(&b), Enabled));
        assert!(ime.admit(&tree, Some(&b), Preedit));
        assert!(ime.admit(&tree, Some(&b), Commit));
    }
}
