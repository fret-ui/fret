//! Platform-independent state for native window adapters.
use fret_core::{ImePurpose, ImeQuery, OccupantId, SeatId, UiTree};
use fret_render::Rect;
use std::time::{Duration, Instant};

/// Pointer baselines (including capture state) and modifiers share a focus lifetime.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct NativeInputFocusState<M, P> {
    /// Last modifier state observed while the window was focused.
    pub modifiers: M,
    /// Cursor and capture baselines scoped to the current focus lifetime.
    pub cursor: P,
}
impl<M: Default, P: Default> NativeInputFocusState<M, P> {
    /// Resets modifiers and cursor state on focus loss.
    pub fn focus(&mut self, focused: bool) {
        if !focused {
            *self = Self::default();
        }
    }
}

/// Combines window occlusion with minimization and pixel extent for redraw decisions.
#[derive(Debug, Default)]
pub struct VisibilityScheduler {
    occluded: bool,
}
impl VisibilityScheduler {
    /// Records the latest occlusion notification from the window system.
    pub fn set_occluded(&mut self, value: bool) {
        self.occluded = value;
    }
    /// Requires a visible, nonminimized window with nonzero physical width and height.
    pub fn drawable(&self, pixels: [u32; 2], minimized: bool) -> bool {
        !self.occluded && !minimized && !pixels.contains(&0)
    }
}

/// Identifies one editor focus and composition lifetime, including rebinds to the same node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImeFocusStamp {
    editor: OccupantId,
    focus_revision: u64,
    epoch: u64,
}

impl ImeFocusStamp {
    /// Captures the focused text editor for a seat.
    pub fn capture(tree: &UiTree, seat: SeatId) -> Option<Self> {
        let editor = tree.focused_for_seat(seat)?;
        Some(Self {
            editor: tree.occupant_id(editor)?,
            focus_revision: tree.focus_revision_for_seat(seat),
            epoch: tree.text_ime_epoch(editor)?,
        })
    }

    /// Checks that the same occupant still owns this focus and composition.
    pub fn is_current(self, tree: &UiTree, seat: SeatId) -> bool {
        Self::capture(tree, seat) == Some(self)
    }

    fn for_query(tree: &UiTree, query: Option<&ImeQuery>) -> Option<Self> {
        let query = query.filter(|q| q.purpose() != ImePurpose::Password)?;
        Self::capture(tree, SeatId::PRIMARY).filter(|stamp| stamp.editor.node() == query.node())
    }
}

/// Native callbacks that affect the input context or carry composition text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeWindowEvent {
    /// The platform acknowledged activation of its input context.
    Enabled,
    /// The platform disabled its current input context.
    Disabled,
    /// A preedit callback carrying nonempty composition text.
    Preedit,
    /// A preedit callback clearing composition text.
    EmptyPreedit,
    /// The platform delivered committed composition text.
    Commit,
}

impl ImeWindowEvent {
    /// Classifies native preedit text for the handoff state machine.
    pub fn preedit(text: &str) -> Self {
        if text.is_empty() {
            Self::EmptyPreedit
        } else {
            Self::Preedit
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ImeState {
    #[default]
    Idle,
    AwaitingEnable,
    Active,
    Disabled {
        allow_commit: bool,
        needs_reenable: bool,
    },
    PendingDisable,
    Draining,
}

/// Tracks the platform context across editor changes and native event batches.
#[derive(Debug)]
#[non_exhaustive]
pub struct ImeHandoffSession<Owner = ImeFocusStamp> {
    owner: Option<Owner>,
    state: ImeState,
}

impl<Owner> Default for ImeHandoffSession<Owner> {
    fn default() -> Self {
        Self {
            owner: None,
            state: ImeState::Idle,
        }
    }
}

impl<Owner: PartialEq> ImeHandoffSession<Owner> {
    /// Retires the old editor as soon as the desired focus or composition changes.
    /// Returns whether the caller must discard its last native cursor area.
    pub fn retire_if_changed(&mut self, desired: Option<Owner>) -> bool {
        self.owner != desired && self.retire()
    }

    /// Retires a context with a successful platform enable, fencing subsequent callbacks.
    pub fn retire(&mut self) -> bool {
        if self.owner.take().is_none() {
            return false;
        }
        self.state = ImeState::PendingDisable;
        true
    }

    /// Sends the pending disable and starts draining only after success.
    pub fn disable(&mut self, send: impl FnOnce() -> bool) -> bool {
        if !self.disable_pending() || !send() {
            return false;
        }
        self.state = ImeState::Draining;
        true
    }

    /// Whether the platform disable still needs to be sent or retried.
    pub fn disable_pending(&self) -> bool {
        self.state == ImeState::PendingDisable
    }

    /// Returns whether a retired context still fences new enable requests.
    pub fn replacement_blocked(&self) -> bool {
        matches!(self.state, ImeState::PendingDisable | ImeState::Draining)
    }

    /// Releases the disable barrier at the end of a batch of native events.
    pub fn finish_event_batch(&mut self) -> bool {
        if self.state != ImeState::Draining {
            return false;
        }
        self.state = ImeState::Idle;
        true
    }

    /// Associates a successful enable with the desired editor.
    pub fn enabled_for(&mut self, owner: Owner) {
        if !self.replacement_blocked() && self.owner.is_none() {
            self.owner = Some(owner);
            self.state = ImeState::AwaitingEnable;
        } else if self.owns(Some(owner))
            && let ImeState::Disabled { needs_reenable, .. } = &mut self.state
        {
            *needs_reenable = false;
        }
    }

    /// Associates an already-enabled platform context with the desired editor,
    /// transitioning directly to active admission without waiting for an enable ack.
    pub fn activate_for(&mut self, owner: Owner) {
        if !self.replacement_blocked() && self.owner.is_none() {
            self.owner = Some(owner);
            self.state = ImeState::Active;
        } else if self.owns(Some(owner))
            && matches!(
                self.state,
                ImeState::AwaitingEnable | ImeState::Disabled { .. }
            )
        {
            self.state = ImeState::Active;
        }
    }

    /// Whether the host has enabled a platform context for the current owner.
    pub fn is_enabled(&self) -> bool {
        self.owner.is_some()
    }

    /// Whether the platform asks the host to re-enable a disabled context.
    pub fn reenable_pending(&self) -> bool {
        matches!(
            self.state,
            ImeState::Disabled {
                needs_reenable: true,
                ..
            }
        )
    }

    /// Whether the context currently admits composition and surrounding-text callbacks.
    pub fn is_active(&self) -> bool {
        self.state == ImeState::Active
    }

    /// Refreshes the owner's stamp when the platform ends a composition on the same editor.
    /// A changed stamp invalidates the trailing commit allowance.
    pub fn refresh_owner(&mut self, owner: Owner) {
        if let Some(current) = &mut self.owner {
            if *current != owner
                && let ImeState::Disabled { allow_commit, .. } = &mut self.state
            {
                *allow_commit = false;
            }
            *current = owner;
        }
    }

    /// Checks the editor identity before admitting native events.
    pub fn owns(&self, owner: Option<Owner>) -> bool {
        self.is_enabled() && self.owner == owner
    }

    /// Admits callbacks after native enable acknowledgment for the current editor.
    pub fn admit(&mut self, owner: Option<Owner>, event: ImeWindowEvent) -> bool {
        if !self.owns(owner) {
            return false;
        }
        use ImeWindowEvent::*;
        self.state = match (self.state, event) {
            (ImeState::AwaitingEnable | ImeState::Active | ImeState::Disabled { .. }, Enabled)
            | (ImeState::Active, Preedit | EmptyPreedit | Commit)
            | (ImeState::Disabled { .. }, Preedit) => ImeState::Active,
            (ImeState::Active, Disabled) => ImeState::Disabled {
                allow_commit: true,
                needs_reenable: true,
            },
            (
                ImeState::Disabled {
                    allow_commit: true,
                    needs_reenable,
                },
                Commit,
            ) => ImeState::Disabled {
                allow_commit: false,
                needs_reenable,
            },
            _ => return false,
        };
        true
    }
}

/// Keep clipped compositions alive and drain retired native input contexts between owners.
#[derive(Debug, Default)]
pub struct ImeWindowAdapter {
    handoff: ImeHandoffSession,
    area: Option<Rect>,
    retry: Option<Instant>,
}

impl ImeWindowAdapter {
    /// Checks whether the native context belongs to the queried primary-seat editor.
    pub fn owns(&self, tree: &UiTree, query: Option<&ImeQuery>) -> bool {
        self.handoff.owns(ImeFocusStamp::for_query(tree, query))
    }

    /// Admit callbacks only for the current editor after native enable acknowledgment.
    pub fn admit(
        &mut self,
        tree: &UiTree,
        query: Option<&ImeQuery>,
        event: ImeWindowEvent,
    ) -> bool {
        if !self
            .handoff
            .admit(ImeFocusStamp::for_query(tree, query), event)
        {
            return false;
        }
        if event == ImeWindowEvent::Disabled {
            self.area = None;
        }
        true
    }

    /// Release the disable barrier at the end of a native event batch.
    pub fn finish_event_batch(&mut self) -> bool {
        self.handoff.finish_event_batch()
    }

    /// Returns the next permitted retry instant after a failed native update.
    pub fn retry(&self) -> Option<Instant> {
        self.retry
    }
    /// Synchronizes IME ownership and candidate area, sending `None` to disable the native context.
    pub fn sync(
        &mut self,
        now: Instant,
        tree: &UiTree,
        query: Option<&ImeQuery>,
        mut send: impl FnMut(Option<Rect>) -> bool,
    ) {
        let desired = ImeFocusStamp::for_query(tree, query);
        if self.handoff.retire_if_changed(desired) {
            self.retry = None;
            self.area = None;
        } else if desired.is_none() && !self.handoff.replacement_blocked() {
            self.retry = None;
        }
        if self.retry.is_some_and(|t| now < t) {
            return;
        }
        self.retry = None;
        if self.handoff.disable_pending() {
            if !self.handoff.disable(|| send(None)) {
                self.retry = Some(now + Duration::from_millis(100));
            }
            return;
        }
        if self.handoff.replacement_blocked() {
            return;
        }
        if let Some(q) = query
            && let Some(desired) = desired
            && !q.clipped()
            && self.area != Some(q.cursor_area())
        {
            if send(Some(q.cursor_area())) {
                self.handoff.enabled_for(desired);
                self.area = Some(q.cursor_area());
            } else {
                self.retry = Some(now + Duration::from_millis(100));
            }
        }
    }
}

/// Differences between successive observations of the same native window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EnvironmentChange {
    dpi: bool,
    scale: bool,
    preferences: bool,
}

impl EnvironmentChange {
    /// Whether the platform's physical pixels per native logical pixel changed.
    pub fn dpi(self) -> bool {
        self.dpi
    }

    /// Whether the effective UI scale changed, including application zoom and snapping.
    pub fn scale(self) -> bool {
        self.scale
    }

    /// Whether the host-supplied platform preferences changed.
    pub fn preferences(self) -> bool {
        self.preferences
    }

    /// Whether any value needs to be published again.
    pub fn any(self) -> bool {
        self.dpi || self.scale || self.preferences
    }
}

/// Tracks the host's latest window metrics and preferences. Keep one per native window.
/// The host supplies its complete preference snapshot, including theme, accessibility and locale.
#[derive(Debug)]
#[non_exhaustive]
pub struct EnvironmentSync<P> {
    observed: Option<(f64, f64, P)>,
    generation: u64,
}

impl<P> Default for EnvironmentSync<P> {
    fn default() -> Self {
        Self {
            observed: None,
            generation: 0,
        }
    }
}

impl<P: PartialEq + Clone> EnvironmentSync<P> {
    /// Changes whenever the observed window metrics or preferences change.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Updates the latest observation while tracking native DPI and UI scale independently.
    pub fn observe(&mut self, dpi: f64, scale: f64, preferences: &P) -> EnvironmentChange {
        let change = self.observed.as_ref().map_or(
            EnvironmentChange {
                dpi: true,
                scale: true,
                preferences: true,
            },
            |(old_dpi, old_scale, old_preferences)| EnvironmentChange {
                dpi: *old_dpi != dpi,
                scale: *old_scale != scale,
                preferences: old_preferences != preferences,
            },
        );
        if change.any() {
            self.observed = Some((dpi, scale, preferences.clone()));
            self.generation += 1;
        }
        change
    }
}

#[test]
fn window_environment_tracks_dpi_scale_and_preferences_independently() {
    let mut sync = EnvironmentSync::default();
    let light = (false, false, false, "en");
    assert!(sync.observe(1.25, 2.0, &light).any());
    let initial = sync.generation();
    assert!(!sync.observe(1.25, 2.0, &light).any());
    assert_eq!(sync.generation(), initial);
    let dpi = sync.observe(1.5, 2.0, &light);
    assert!(dpi.dpi() && !dpi.scale() && !dpi.preferences());
    assert_eq!(sync.generation(), initial + 1);
    let scale = sync.observe(1.5, 2.25, &light);
    assert!(!scale.dpi() && scale.scale() && !scale.preferences());
    for preferences in [
        (true, false, false, "en"),
        (true, true, false, "en"),
        (true, true, true, "en"),
        (true, true, true, "ar"),
    ] {
        let change = sync.observe(1.5, 2.25, &preferences);
        assert!(!change.dpi() && !change.scale() && change.preferences());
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
    tree.set_focus(Some(query.node()));
    assert_eq!(tree.focused(), Some(query.node()));
    let now = Instant::now();
    ime.sync(now, &tree, Some(&query), |_| false);
    assert!(!ime.owns(&tree, Some(&query)));
    let retry = ime.retry().unwrap();
    assert!(retry > now);
    ime.sync(now, &tree, Some(&query), |_| panic!("early retry"));
    ime.sync(retry, &tree, Some(&query), |area| {
        area == Some(query.cursor_area())
    });
    assert!(ime.owns(&tree, Some(&query)));
    query = query.with_clipped(true);
    query = query.with_cursor_area(Rect::default());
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
    ImeQuery::new(
        node,
        ImePurpose::Search,
        Rect::new(1., 2., 3., 4.),
        false,
        None,
    )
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
        tree.set_focus(Some(a.node()));
        assert_eq!(tree.focused(), Some(a.node()));
        let now = Instant::now();
        let mut ime = ImeWindowAdapter::default();
        ime.sync(now, &tree, Some(&a), |area| area == Some(a.cursor_area()));
        assert!(ime.admit(&tree, Some(&a), Enabled));
        assert!(ime.admit(&tree, Some(&a), Preedit));
        if rebind {
            tree.retire_occupant(a.node()).unwrap();
            tree.set_text_editing(a.node(), true);
        } else {
            tree.set_focus(Some(b.node()));
            assert_eq!(tree.focused(), Some(b.node()));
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
        ime.sync(due, &tree, Some(&b), |area| area == Some(b.cursor_area()));
        assert!(!ime.admit(&tree, Some(&b), Commit));
        assert!(!ime.admit(&tree, Some(&b), Disabled));
        assert!(ime.owns(&tree, Some(&b)));
        assert!(ime.admit(&tree, Some(&b), Enabled));
        assert!(ime.admit(&tree, Some(&b), Preedit));
        assert!(ime.admit(&tree, Some(&b), Commit));
    }
}

#[test]
fn disabled_native_context_admits_only_one_trailing_commit() {
    use ImeWindowEvent::*;

    let mut tree = UiTree::new();
    let query = ime_editor(&mut tree);
    tree.set_focus(Some(query.node()));
    let mut ime = ImeWindowAdapter::default();
    ime.sync(Instant::now(), &tree, Some(&query), |_| true);
    for (event, admitted) in [
        (Enabled, true),
        (Disabled, true),
        (ImeWindowEvent::preedit(""), false),
        (Commit, true),
        (Commit, false),
        (ImeWindowEvent::preedit("reopen"), true),
        (Commit, true),
    ] {
        assert_eq!(ime.admit(&tree, Some(&query), event), admitted, "{event:?}");
    }
}

#[test]
fn activate_for_admits_direct_commits_without_enable_ack_and_respects_fence() {
    use ImeWindowEvent::*;

    let mut session = ImeHandoffSession::default();
    session.activate_for(1u32);
    assert!(session.is_enabled());
    assert!(session.is_active());
    assert!(!session.reenable_pending());
    assert!(session.admit(Some(1), Commit));
    assert!(session.admit(Some(1), Commit));
    assert!(!session.admit(Some(2), Commit));

    // After Disabled, AlreadyEnabled re-activation restores active admission directly.
    assert!(session.admit(Some(1), Disabled));
    assert!(session.reenable_pending());
    session.activate_for(1);
    assert!(session.is_active());
    assert!(!session.reenable_pending());
    assert!(session.admit(Some(1), Commit));
    assert!(session.admit(Some(1), Commit));

    // Retirement fence still blocks activation until the disable batch drains.
    assert!(session.retire());
    session.activate_for(2);
    assert!(!session.owns(Some(2)));
    assert!(session.disable(|| true));
    session.activate_for(2);
    assert!(!session.owns(Some(2)));
    assert!(session.finish_event_batch());
    session.activate_for(2);
    assert!(session.is_active());
    assert!(session.admit(Some(2), Commit));
}
