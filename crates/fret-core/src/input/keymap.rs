use crate::tree::NodeCapabilities as Caps;
use std::{
    borrow::Cow,
    cmp::Reverse,
    iter::successors,
    sync::{Arc, Weak},
    time::Duration,
};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use slotmap::SparseSecondaryMap;
use smallvec::{SmallVec, smallvec};

use super::commands::InvocationArgs;
use super::{
    ActionId, ChangeSource, CommandAvailability, CommandContext, CommandRegistry, CommandRoute,
    ContextDomain, ContextTag, HitFilter, InputContext, InputPath, KeyStroke, RoutingReason,
    SeatId, SeatStamp, ShortcutPlatform,
};
use crate::{
    NodeId, RoutingVerdict, UiTree, UiValue,
    behaviors::{Interaction, scope::ScopeKind},
    tree::next_identity,
};

mod catalog;
mod when;
pub use catalog::{
    DetailedShortcutConflict, ShortcutCatalog, ShortcutConflict, ShortcutConflictKind,
    ShortcutEntry, ShortcutOwner,
};
use when::CompiledWhen;
pub use when::{WhenCompileError, WhenExpr, WhenExprId, WhenOperand};

const DEFAULT_CHORD_TIMEOUT: Duration = Duration::from_secs(1);

/// How the chord router handles an unmatched non-modifier second stroke while a prefix is armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChordMissPolicy {
    /// VS Code `KeybindingService` behavior: consume the unmatched stroke, cancel the armed
    /// prefix, and publish [`ChordFeedback::Unbound`] without leaking into text or controls.
    #[default]
    ConsumeAndReport,
    /// If the armed prefix also matches a shorter fallback command, fire that fallback command
    /// immediately and consume the unmatched second stroke; otherwise behave like
    /// [`Self::ConsumeAndReport`].
    FlushFallbackThenConsume,
    /// `tinykeys`-compatible behavior: cancel the armed prefix and replay the unmatched stroke
    /// through standalone shortcut and normal key routing.
    Replay,
}

/// Configurable timeouts and miss handling for multi-stroke shortcut chords.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChordPolicy {
    /// How long a pure chord prefix waits for its next stroke before expiring.
    pub prefix_timeout: Duration,
    /// How long an ambiguous prefix with a shorter fallback command waits before firing the fallback.
    pub fallback_timeout: Duration,
    /// Behavior when a non-modifier second stroke does not match any candidate extending the prefix.
    pub miss_policy: ChordMissPolicy,
}

impl Default for ChordPolicy {
    fn default() -> Self {
        Self {
            prefix_timeout: DEFAULT_CHORD_TIMEOUT,
            fallback_timeout: DEFAULT_CHORD_TIMEOUT,
            miss_policy: ChordMissPolicy::ConsumeAndReport,
        }
    }
}

/// Read-only status projection for the active or most recently terminated chord on `(surface, seat)`.
#[derive(Debug, Clone, Copy)]
pub enum ChordFeedback<'a> {
    /// A chord prefix is currently armed and waiting for the next stroke or fallback timeout.
    Pending {
        /// Strokes already entered with modifiers resolved.
        prefix_strokes: &'a [KeyStroke],
        /// Number of live bindings that can extend this prefix.
        candidate_count: usize,
        /// Next expiration deadline in monotonic nanoseconds when a host clock is active.
        deadline_ns: Option<u64>,
    },
    /// A non-modifier second stroke did not match any binding extending the armed prefix.
    Unbound {
        /// Prefix strokes entered before the miss.
        prefix: &'a [KeyStroke],
        /// The unmatched second stroke that was consumed.
        second: &'a KeyStroke,
    },
    /// An armed prefix was cancelled by Escape, blur, focus loss, or route retirement.
    Cancelled,
}

impl KeyStroke {
    /// Tests this binding against a host stroke using the keymap's directional matching
    /// rules for physical keys, logical characters, keypad aliases and lock state.
    pub fn matches_event(&self, event: &Self) -> bool {
        self.matches(event)
    }
}

/// A key stroke with an optional runtime primary modifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutStroke {
    /// Stroke and explicit modifiers before applying the platform's primary modifier.
    pub stroke: KeyStroke,
    /// Adds Command on macOS or Control on other platforms when resolving the stroke.
    pub primary: bool,
}

impl From<KeyStroke> for ShortcutStroke {
    fn from(stroke: KeyStroke) -> Self {
        Self {
            stroke,
            primary: false,
        }
    }
}

/// A nonempty sequence of shortcut strokes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Box<[ShortcutStroke]>")]
pub struct KeyChord(Box<[ShortcutStroke]>);

impl KeyChord {
    /// Collects ordered strokes, returning `None` for an empty sequence.
    pub fn new(strokes: impl IntoIterator<Item = ShortcutStroke>) -> Option<Self> {
        Self::try_from(strokes.into_iter().collect::<Box<_>>()).ok()
    }

    /// Creates a shortcut that is complete after one stroke.
    pub fn single(stroke: impl Into<ShortcutStroke>) -> Self {
        Self(Box::new([stroke.into()]))
    }

    /// Borrows strokes in the order they must be entered.
    pub fn strokes(&self) -> &[ShortcutStroke] {
        &self.0
    }

    /// Resolves platform modifiers and formats the sequence for display.
    pub fn label(&self, platform: ShortcutPlatform) -> String {
        super::keys::shortcut_label(
            self.0.iter().map(|stroke| stroke.resolved(platform)),
            platform,
        )
    }
}

impl TryFrom<Box<[ShortcutStroke]>> for KeyChord {
    type Error = &'static str;

    fn try_from(strokes: Box<[ShortcutStroke]>) -> Result<Self, Self::Error> {
        (!strokes.is_empty())
            .then_some(Self(strokes))
            .ok_or("a chord requires at least one stroke")
    }
}

/// A context-sensitive shortcut with optional binding-specific arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyBinding {
    pub(super) chord: KeyChord,
    pub(super) context: Option<ContextTag>,
    #[serde(default)]
    pub(super) when: Option<WhenExprId>,
    pub(super) action: ActionId,
    pub(super) args: Option<UiValue>,
    pub(super) layer: i32,
    pub(super) allow_in_text_input: bool,
    pub(super) repeat: bool,
    #[serde(default)]
    pub(super) route: KeyRoutePolicy,
}

/// Route lookup policy for a shortcut binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyRoutePolicy {
    /// Resolves the shortcut against the seat's focus route (`focused` / `focus`).
    #[default]
    Focus,
    /// Gives the current hover route the first opportunity to match before focus lookup.
    HoverThenFocus,
    /// Resolves within the enclosing focus or portal scope (`scope`).
    Scope,
    /// Resolves across the entire presenting window/surface (`window`).
    Window,
    /// Resolves globally regardless of focus or modal scope (`global`).
    Global,
}

impl KeyBinding {
    /// Creates a focus-route binding with default priority and no context restrictions.
    pub const fn new(chord: KeyChord, action: ActionId) -> Self {
        Self {
            chord,
            action,
            context: None,
            when: None,
            args: None,
            layer: 0,
            allow_in_text_input: false,
            repeat: false,
            route: KeyRoutePolicy::Focus,
        }
    }

    /// Redirects this shortcut to another action.
    #[must_use]
    pub const fn with_action(mut self, action: ActionId) -> Self {
        self.action = action;
        self
    }

    /// Replaces the shortcut sequence while preserving its action and route.
    #[must_use]
    pub fn with_chord(mut self, chord: KeyChord) -> Self {
        self.chord = chord;
        self
    }

    /// Moves the shortcut sequence out for remapping.
    pub fn into_chord(self) -> KeyChord {
        self.chord
    }

    /// Restricts matching to routes carrying this tag.
    #[must_use]
    pub fn with_context(mut self, context: Option<ContextTag>) -> Self {
        self.context = context;
        self
    }

    /// Requires a predicate compiled by the owning keymap.
    #[must_use]
    pub const fn with_when(mut self, when: Option<WhenExprId>) -> Self {
        self.when = when;
        self
    }

    /// Supplies arguments that override command defaults.
    #[must_use]
    pub fn with_args(mut self, args: Option<UiValue>) -> Self {
        self.args = args;
        self
    }

    /// Changes the priority of this binding. Higher layers win.
    #[must_use]
    pub const fn with_layer(mut self, layer: i32) -> Self {
        self.layer = layer;
        self
    }

    /// Controls whether the shortcut can run while editing text.
    #[must_use]
    pub const fn with_allow_in_text_input(mut self, allow_in_text_input: bool) -> Self {
        self.allow_in_text_input = allow_in_text_input;
        self
    }

    /// Controls whether repeated key presses can trigger this binding.
    #[must_use]
    pub const fn with_repeat(mut self, repeat: bool) -> Self {
        self.repeat = repeat;
        self
    }

    /// Selects the route used to resolve command context.
    #[must_use]
    pub const fn with_route(mut self, route: KeyRoutePolicy) -> Self {
        self.route = route;
        self
    }

    /// Ordered input sequence required by this binding.
    pub const fn chord(&self) -> &KeyChord {
        &self.chord
    }

    /// Required context tag on the resolved route, or `None` for an unrestricted tag.
    pub const fn context(&self) -> Option<&ContextTag> {
        self.context.as_ref()
    }

    /// Optional predicate compiled in the owning [`Keymap`].
    pub const fn when(&self) -> Option<WhenExprId> {
        self.when
    }

    /// Action to invoke once the binding matches.
    pub const fn action(&self) -> ActionId {
        self.action
    }

    /// Binding-specific arguments that take precedence over command defaults and resolution.
    pub const fn args(&self) -> Option<&UiValue> {
        self.args.as_ref()
    }

    /// Match priority, with higher layers taking precedence over lower layers.
    pub const fn layer(&self) -> i32 {
        self.layer
    }

    /// Permits this binding while the current target is editing text.
    pub const fn allow_in_text_input(&self) -> bool {
        self.allow_in_text_input
    }

    /// Accepts repeated key-down events for this single-stroke binding.
    pub const fn repeat(&self) -> bool {
        self.repeat
    }

    /// Determines which input route supplies command context.
    pub const fn route(&self) -> KeyRoutePolicy {
        self.route
    }

    fn effective_chord<'a>(&'a self, commands: &'a CommandRegistry) -> &'a KeyChord {
        commands.shortcut(self.action).unwrap_or(&self.chord)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingId {
    Host(usize),
    Mount {
        root: NodeId,
        revision: u64,
        position: usize,
    },
}

impl BindingId {
    fn position(self) -> usize {
        match self {
            Self::Host(position) | Self::Mount { position, .. } => position,
        }
    }
}

#[derive(Debug)]
struct PendingFallback {
    matched: ShortcutMatch,
    source: ChangeSource,
}

#[derive(Debug)]
struct PendingChord {
    context: CommandContext,
    _timer: Option<crate::behaviors::MountTimer>,
    strokes: SmallVec<[KeyStroke; 3]>,
    fallback: Option<PendingFallback>,
    // Absolute with a host clock, remaining time for caller-driven animation steps.
    deadline: Duration,
    candidates: ChordCandidates,
}

type ChordCandidates = SmallVec<[BindingId; 4]>;

fn stroke_change_source(stroke: &KeyStroke) -> ChangeSource {
    if stroke.key.is_gamepad() {
        ChangeSource::Gamepad
    } else {
        ChangeSource::Keyboard
    }
}

#[derive(Debug)]
struct SeatChordFeedback {
    surface: NodeId,
    seat: SeatStamp,
    state: StoredChordFeedback,
}

#[derive(Debug)]
enum StoredChordFeedback {
    Unbound {
        prefix: SmallVec<[KeyStroke; 3]>,
        second: KeyStroke,
    },
    Cancelled,
}

/// A prefix waiting for another stroke or for its shorter command to time out.
#[derive(Debug, Clone, Copy)]
pub struct PendingKeyChord<'a> {
    pub(crate) surface: NodeId,
    pub(crate) seat: SeatId,
    pub(crate) domain: Option<&'a ContextDomain>,
    pub(crate) strokes: &'a [KeyStroke],
    pub(crate) fallback_action: Option<ActionId>,
    pub(crate) remaining_seconds: f32,
}

impl<'a> PendingKeyChord<'a> {
    /// Borrows a captured prefix and its remaining timeout.
    pub const fn new(
        surface: NodeId,
        seat: SeatId,
        domain: Option<&'a ContextDomain>,
        strokes: &'a [KeyStroke],
        fallback_action: Option<ActionId>,
        remaining_seconds: f32,
    ) -> Self {
        Self {
            surface,
            seat,
            domain,
            strokes,
            fallback_action,
            remaining_seconds,
        }
    }

    /// Surface on which the prefix was captured.
    pub const fn surface(&self) -> NodeId {
        self.surface
    }

    /// Seat that entered the prefix.
    pub const fn seat(&self) -> SeatId {
        self.seat
    }

    /// Domain resolved from the prefix's captured command context.
    pub const fn domain(&self) -> Option<&'a ContextDomain> {
        self.domain
    }

    /// Strokes already entered, with modifiers resolved.
    pub const fn strokes(&self) -> &'a [KeyStroke] {
        self.strokes
    }

    /// The latest complete prefix, if one is waiting for its timeout.
    pub const fn fallback_action(&self) -> Option<ActionId> {
        self.fallback_action
    }

    /// Remaining time before the prefix expires or its shorter command runs.
    pub const fn remaining_seconds(&self) -> f32 {
        self.remaining_seconds
    }
}

impl PendingKeyChord<'_> {
    /// Formats the entered strokes for platform-specific shortcut prompts.
    pub fn label(self, platform: ShortcutPlatform) -> String {
        let mut out = String::new();
        self.write_label(&mut out, platform);
        out
    }

    /// Appends the formatted strokes to `out` without allocating when `out` has capacity.
    pub fn write_label(self, out: &mut String, platform: ShortcutPlatform) {
        super::keys::write_shortcut_label_refs(out, self.strokes.iter(), platform);
    }
}

/// Retained host and mount shortcuts, compiled conditions, and pending chord state.
#[derive(Debug, Default)]
pub struct Keymap {
    pub(super) commands: CommandRegistry,
    mounts: FxHashMap<NodeId, InstalledKeymap>,
    when_exprs: FxHashMap<WhenExprId, (CompiledWhen, Arc<WhenExpr>)>,
    contexts: SparseSecondaryMap<NodeId, KeyContext>,
    hover_mounts: usize,
    policy: ChordPolicy,
    pending: SmallVec<[PendingChord; 1]>,
    candidate_pool: SmallVec<[ChordCandidates; 2]>,
    feedback: SmallVec<[SeatChordFeedback; 2]>,
    chord_revision: u64,
    pub(super) last_routing_verdict: Option<(NodeId, SeatId, RoutingVerdict)>,
    host_time: Option<Duration>,
}

#[derive(Debug)]
struct InstalledKeymap {
    revision: u64,
    bindings: Vec<KeyBinding>,
    owner: Option<Weak<()>>,
    hover_first: bool,
}

impl InstalledKeymap {
    fn is_live(&self) -> bool {
        self.owner
            .as_ref()
            .is_none_or(|owner| owner.strong_count() != 0)
    }
}

/// Identifies exactly one host binding, independent of its position or action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeymapBindingToken(u64);

/// Groups host bindings for removal when a plugin or other owner retires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeymapOwnerId(u64);

impl KeymapOwnerId {
    /// Allocates a fresh identity that can be shared across keymaps.
    pub fn new() -> Self {
        Self(next_identity())
    }
}

impl Default for KeymapOwnerId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
pub(super) struct HostBinding {
    focus_bound: bool,
    token: KeymapBindingToken,
    owner: Option<KeymapOwnerId>,
    pub(super) binding: KeyBinding,
    pub(super) registered: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct KeyContextId(NodeId, u64);

#[derive(Debug)]
struct KeyContext {
    tag: ContextTag,
    revision: u64,
    owner: Option<Weak<()>>,
}

impl KeyContext {
    fn is_live(&self) -> bool {
        self.owner
            .as_ref()
            .is_none_or(|owner| owner.strong_count() != 0)
    }
}

fn same_owner(left: Option<&Weak<()>>, right: Option<&Weak<()>>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.ptr_eq(right),
        (None, None) => true,
        _ => false,
    }
}

impl Keymap {
    /// Returns the active timeout and miss policy for multi-stroke chords.
    pub fn chord_policy(&self) -> ChordPolicy {
        self.policy
    }

    /// Updates the timeout and miss policy for subsequent multi-stroke chords.
    pub fn set_chord_policy(&mut self, policy: ChordPolicy) {
        self.policy = policy;
    }

    #[cfg(debug_assertions)]
    pub(super) fn retired(&self, id: NodeId) -> bool {
        !self.contexts.contains_key(id)
            && !self.mounts.contains_key(&id)
            && self.commands.retired(id)
            && self.feedback.iter().all(|entry| entry.surface != id)
    }

    pub(super) fn has_pending_chords(&self) -> bool {
        !self.pending.is_empty()
    }

    fn bump_chord_revision(&mut self) {
        self.chord_revision = self.chord_revision.wrapping_add(1);
    }

    fn take_candidates(&mut self) -> ChordCandidates {
        self.candidate_pool
            .pop()
            .map(|mut buf| {
                buf.clear();
                buf
            })
            .unwrap_or_default()
    }

    fn recycle_candidates(&mut self, mut candidates: ChordCandidates) {
        if candidates.spilled() && self.candidate_pool.len() < 4 {
            candidates.clear();
            self.candidate_pool.push(candidates);
        }
    }

    fn set_seat_feedback(&mut self, surface: NodeId, seat: SeatStamp, state: StoredChordFeedback) {
        if let Some(entry) = self
            .feedback
            .iter_mut()
            .find(|entry| entry.surface == surface && entry.seat.seat == seat.seat)
        {
            entry.seat = seat;
            entry.state = state;
        } else {
            self.feedback.push(SeatChordFeedback {
                surface,
                seat,
                state,
            });
        }
        self.bump_chord_revision();
    }

    fn clear_seat_feedback(&mut self, surface: NodeId, seat: SeatId) -> bool {
        if let Some(index) = self
            .feedback
            .iter()
            .position(|entry| entry.surface == surface && entry.seat.seat == seat)
        {
            self.feedback.swap_remove(index);
            self.bump_chord_revision();
            true
        } else {
            false
        }
    }

    fn chord_timeout(&self, has_fallback: bool) -> Duration {
        if has_fallback {
            self.policy.fallback_timeout
        } else {
            self.policy.prefix_timeout
        }
    }

    /// Compiles a bounded predicate owned by this keymap. IDs from other keymaps fail closed.
    pub fn compile_when(&mut self, expr: &WhenExpr) -> Result<WhenExprId, WhenCompileError> {
        let compiled = CompiledWhen::compile(expr)?;
        let id = WhenExprId::new();
        self.when_exprs
            .insert(id, (compiled, Arc::new(expr.clone())));
        Ok(id)
    }

    /// Removes a compiled predicate. Bindings that still reference it cannot match.
    pub fn remove_when(&mut self, id: WhenExprId) -> bool {
        self.when_exprs.remove(&id).is_some()
    }

    fn when_matches(&self, binding: &KeyBinding, context: &CommandContext) -> bool {
        binding.when.is_none_or(|id| {
            self.when_exprs
                .get(&id)
                .is_some_and(|(program, _)| program.matches(context))
        })
    }

    /// Adds a host binding. If the action is registered, it uses the command descriptor.
    pub fn bind(&mut self, binding: KeyBinding) {
        self.bind_tracked(binding);
    }

    /// Bind a shortcut whose pending strokes and fallback expire when the seat
    /// leaves its original focus node. Other bindings retain their captured route.
    pub fn bind_to_focus(&mut self, binding: KeyBinding) -> KeymapBindingToken {
        self.insert_host(None, binding, true)
    }

    /// Adds a host binding and returns a handle for exact removal.
    pub fn bind_tracked(&mut self, binding: KeyBinding) -> KeymapBindingToken {
        self.insert_host(None, binding, false)
    }

    /// Adds a binding removable individually or with the owner's other bindings.
    pub fn bind_owned(&mut self, owner: KeymapOwnerId, binding: KeyBinding) -> KeymapBindingToken {
        self.insert_host(Some(owner), binding, false)
    }

    fn insert_host(
        &mut self,
        owner: Option<KeymapOwnerId>,
        binding: KeyBinding,
        focus_bound: bool,
    ) -> KeymapBindingToken {
        let token = KeymapBindingToken(next_identity());
        let registered = self.commands.get(binding.action).is_some();
        self.commands.host_bindings.push(HostBinding {
            focus_bound,
            binding,
            registered,
            owner,
            token,
        });
        if !self.pending.is_empty() {
            self.pending.clear();
            self.bump_chord_revision();
        }
        token
    }

    /// Removes exactly one binding. Stale and foreign tokens have no effect.
    pub fn unbind(&mut self, token: KeymapBindingToken) -> bool {
        self.remove_host(|host| host.token == token) != 0
    }

    /// Removes this owner's bindings in one pass and preserves all other precedence.
    pub fn unbind_owner(&mut self, owner: KeymapOwnerId) -> usize {
        self.remove_host(|host| host.owner == Some(owner))
    }

    fn remove_host(&mut self, remove: impl Fn(&HostBinding) -> bool) -> usize {
        let bindings = &mut self.commands.host_bindings;
        let before = bindings.len();
        bindings.retain(|host| !remove(host));
        let removed = before - bindings.len();
        if removed != 0 && !self.pending.is_empty() {
            // Pending host candidates and their fallbacks use insertion positions.
            self.pending.clear();
            self.bump_chord_revision();
        }
        removed
    }

    /// Clears host bindings. Mounts own the lifetime of their installed bindings.
    pub fn clear(&mut self) {
        self.commands.host_bindings.clear();
        if !self.pending.is_empty() {
            self.pending.clear();
            self.bump_chord_revision();
        }
    }

    fn has_hover_bindings(&self) -> bool {
        self.hover_mounts != 0
            || self
                .commands
                .host_bindings
                .iter()
                .any(|host| host.binding.route == KeyRoutePolicy::HoverThenFocus)
    }

    pub(super) fn context_is_live(&self, id: KeyContextId, tag: &ContextTag) -> bool {
        self.contexts.get(id.0).is_some_and(|context| {
            context.revision == id.1 && context.tag == *tag && context.is_live()
        })
    }

    fn binding(&self, id: BindingId) -> Option<Binding<'_>> {
        // A mount revision makes an in-progress stroke refer to the installation that matched it.
        let binding = match id {
            BindingId::Host(position) => {
                let host = self.commands.host_bindings.get(position)?;
                Binding {
                    spec: &host.binding,
                    registered: host.registered,
                    owner: None,
                }
            }
            BindingId::Mount {
                root,
                revision,
                position,
            } => {
                let map = self.mounts.get(&root)?;
                if map.revision != revision || !map.is_live() {
                    return None;
                }
                Binding {
                    spec: map.bindings.get(position)?,
                    registered: true,
                    owner: map.owner.as_ref(),
                }
            }
        };
        Some(binding)
    }

    fn live_binding(&self, id: BindingId, context: &CommandContext) -> Option<Binding<'_>> {
        let binding = self.binding(id)?;
        let tag_live = binding.spec.context.as_ref().is_none_or(|tag| {
            context
                .tags
                .iter()
                .zip(&context.tag_sources)
                .any(|(matched, &source)| matched == tag && self.context_is_live(source, tag))
        });
        (tag_live
            && self.when_matches(binding.spec, context)
            && (!binding.registered || self.commands.get(binding.spec.action).is_some()))
        .then_some(binding)
    }

    fn now(&self) -> Duration {
        self.host_time.unwrap_or_default()
    }
}

struct Binding<'a> {
    spec: &'a KeyBinding,
    registered: bool,
    owner: Option<&'a Weak<()>>,
}

#[derive(Clone, Copy)]
struct Candidate<'a> {
    id: BindingId,
    binding: &'a KeyBinding,
    chord: &'a KeyChord,
    score: BindingScore,
}

// Only enabled bindings survive the first stroke of a longer chord.
fn can_extend(availability: &CommandAvailability) -> bool {
    *availability == CommandAvailability::Enabled
}

#[derive(Debug, Clone, Copy)]
struct RankedBinding {
    id: BindingId,
    score: BindingScore,
    display: bool,
}

/// Binding IDs keep scratch storage independent of the tree borrow.
#[derive(Debug, Default)]
pub(super) struct ShortcutScratch {
    candidates: SmallVec<[RankedBinding; 8]>,
    hover_claims: SmallVec<[BindingId; 8]>,
}

type BindingScore = (i32, usize, Reverse<usize>, usize);

#[derive(Clone, Copy)]
pub(super) struct ShortcutSource<'a> {
    pub map: &'a Keymap,
    pub commands: &'a CommandRegistry,
    pub platform: ShortcutPlatform,
    pub show_disabled: bool,
}

#[derive(Debug)]
struct ShortcutMatch {
    id: BindingId,
    availability: CommandAvailability,
    args: Option<UiValue>,
}

#[derive(Default)]
struct ShortcutProbe {
    longer: ChordCandidates,
    complete: Option<ShortcutMatch>,
    blocked_prefix: Option<CommandAvailability>,
}

impl ShortcutProbe {
    fn matched(&self) -> bool {
        !self.longer.is_empty() || self.complete.is_some() || self.blocked_prefix.is_some()
    }
}

impl UiTree {
    pub(super) fn shortcut_source(&self) -> ShortcutSource<'_> {
        ShortcutSource {
            map: self.keymap(),
            commands: self.commands(),
            platform: self.shortcut_platform(),
            show_disabled: false,
        }
    }

    /// Borrows the tree's shortcut map.
    pub fn keymap(&self) -> &Keymap {
        &self.input.keymap
    }
    /// Cancels pending chords before granting mutable access to the shortcut map.
    pub fn keymap_mut(&mut self) -> &mut Keymap {
        self.reset_key_chord();
        &mut self.input.keymap
    }

    /// Installs all bindings for a live mount root, replacing any previous set in one operation.
    /// They require registered commands and input routes through that mount.
    pub fn install_keymap(&mut self, mount_root: NodeId, bindings: Vec<KeyBinding>) -> bool {
        self.install_keymap_for(mount_root, bindings, None)
    }

    /// Installs bindings for a mount handle. Dropping the owner also retires its chord candidates.
    pub fn install_owned_keymap(
        &mut self,
        mount_root: NodeId,
        bindings: Vec<KeyBinding>,
        owner: Weak<()>,
    ) -> bool {
        self.install_keymap_for(mount_root, bindings, Some(owner))
    }

    fn install_keymap_for(
        &mut self,
        mount_root: NodeId,
        bindings: Vec<KeyBinding>,
        owner: Option<Weak<()>>,
    ) -> bool {
        if self.kind(mount_root).is_none()
            || owner
                .as_ref()
                .is_some_and(|owner| owner.strong_count() == 0)
        {
            return false;
        }
        if bindings.is_empty() {
            self.uninstall_keymap(mount_root);
        } else {
            if let Some(installed) = self.input.keymap.mounts.get(&mount_root)
                && installed.bindings == bindings
                && same_owner(installed.owner.as_ref(), owner.as_ref())
            {
                return true;
            }
            let hover_first = bindings
                .iter()
                .any(|binding| binding.route == KeyRoutePolicy::HoverThenFocus);
            self.note(mount_root, Caps::INPUT);
            let keymap = &mut self.input.keymap;
            let previous = keymap.mounts.insert(
                mount_root,
                InstalledKeymap {
                    revision: next_identity(),
                    bindings,
                    owner,
                    hover_first,
                },
            );
            keymap.hover_mounts += usize::from(hover_first);
            keymap.hover_mounts -=
                usize::from(previous.is_some_and(|installed| installed.hover_first));
            self.prune_key_chord();
        }
        true
    }

    /// Removes a mount's shortcut bindings and prunes their pending chord candidates.
    /// Returns whether the mount had an installed map.
    pub fn uninstall_keymap(&mut self, mount_root: NodeId) -> bool {
        let keymap = &mut self.input.keymap;
        let Some(removed) = keymap.mounts.remove(&mount_root) else {
            return false;
        };
        keymap.hover_mounts -= usize::from(removed.hover_first);
        self.prune_key_chord();
        true
    }

    /// Assigns a host-managed key context tag to a retained node.
    pub fn set_key_context(&mut self, node: NodeId, tag: Option<ContextTag>) {
        self.set_key_context_for(node, tag, None);
    }

    /// Associates an authored tag with the same owner as its mount's installed bindings.
    /// Clearing an owned tag only affects the mount that supplied it.
    pub fn set_owned_key_context(
        &mut self,
        node: NodeId,
        tag: Option<ContextTag>,
        owner: Weak<()>,
    ) {
        self.set_key_context_for(node, tag, Some(owner));
    }

    fn set_key_context_for(
        &mut self,
        node: NodeId,
        tag: Option<ContextTag>,
        owner: Option<Weak<()>>,
    ) {
        let contexts = &self.input.keymap.contexts;
        match tag {
            Some(tag) => {
                if self.kind(node).is_none()
                    || owner
                        .as_ref()
                        .is_some_and(|owner| owner.strong_count() == 0)
                    || contexts.get(node).is_some_and(|current| {
                        current.tag == tag && same_owner(current.owner.as_ref(), owner.as_ref())
                    })
                {
                    return;
                }
                self.note(node, Caps::INPUT);
                self.input.keymap.contexts.insert(
                    node,
                    KeyContext {
                        tag,
                        revision: next_identity(),
                        owner,
                    },
                );
            }
            None => {
                if !contexts.get(node).is_some_and(|context| {
                    owner.is_none() || same_owner(context.owner.as_ref(), owner.as_ref())
                }) {
                    return;
                }
                self.input.keymap.contexts.remove(node);
            }
        }
        self.sync_key_context_scope(node);
        self.prune_key_chord();
    }

    pub(in crate::input) fn sync_key_context_scope(&mut self, node: NodeId) {
        if self.key_context(node).is_some() || self.command_context_has_domain(node) {
            self.register_retained_scope(
                node,
                ScopeKind::KeyContext,
                Some(self.interaction_root(node)),
                Default::default(),
            );
        } else {
            self.scope_tree.unregister(node, ScopeKind::KeyContext);
        }
    }

    pub(crate) fn key_context_scope_live(&self, node: NodeId) -> bool {
        self.key_context(node).is_some() || self.command_context_has_domain(node)
    }

    pub(super) fn key_context(&self, node: NodeId) -> Option<(&ContextTag, KeyContextId)> {
        let context = self
            .input
            .keymap
            .contexts
            .get(node)
            .filter(|context| context.is_live())?;
        Some((&context.tag, KeyContextId(node, context.revision)))
    }

    /// Returns the active chord timeout and miss policy for this tree.
    pub fn chord_policy(&self) -> ChordPolicy {
        self.input.keymap.chord_policy()
    }

    /// Updates the chord timeout and miss policy without cancelling unrelated bindings.
    pub fn set_chord_policy(&mut self, policy: ChordPolicy) {
        self.input.keymap.set_chord_policy(policy);
    }

    /// Monotonic revision incremented whenever pending chord state or chord feedback changes.
    /// Hosts can compare this integer in `O(1)` (`0 B`) to skip redundant status-bar projections.
    /// Note: external `Weak` mount-owner drops are reflected once `resolve_keymap_deadlines` (or
    /// any keymap mutation / input dispatch) prunes dead candidates.
    pub fn pending_chord_revision(&self) -> u64 {
        self.input.keymap.chord_revision
    }

    /// Returns the active prefix or most recent unbound/cancelled feedback for `(surface, seat)`.
    pub fn pending_chord_feedback(
        &self,
        surface: NodeId,
        seat: SeatId,
    ) -> Option<ChordFeedback<'_>> {
        let map = &self.input.keymap;
        if let Some(pending) = map.pending.iter().find(|pending| {
            pending.context.surface == surface
                && pending.context.seat == seat
                && self.pending_chord_is_live(pending)
        }) {
            let candidate_count = pending
                .candidates
                .iter()
                .filter(|&&id| self.pending_binding(id, pending).is_some())
                .count();
            let deadline_ns = map
                .host_time
                .map(|_| u64::try_from(pending.deadline.as_nanos()).unwrap_or(u64::MAX));
            return Some(ChordFeedback::Pending {
                prefix_strokes: &pending.strokes,
                candidate_count,
                deadline_ns,
            });
        }
        let stamp = self.seat_stamp(seat);
        let feedback = map
            .feedback
            .iter()
            .find(|entry| entry.surface == surface && entry.seat == stamp)?;
        Some(match &feedback.state {
            StoredChordFeedback::Unbound { prefix, second } => {
                ChordFeedback::Unbound { prefix, second }
            }
            StoredChordFeedback::Cancelled => ChordFeedback::Cancelled,
        })
    }

    /// Formats the current chord status for `(surface, seat)` into `out` with zero allocations
    /// once `out` has capacity. Returns `true` when status text was written (`Pending` or `Unbound`).
    pub fn write_chord_status(
        &self,
        surface: NodeId,
        seat: SeatId,
        platform: ShortcutPlatform,
        out: &mut String,
    ) -> bool {
        out.clear();
        match self.pending_chord_feedback(surface, seat) {
            Some(ChordFeedback::Pending { prefix_strokes, .. }) => {
                super::keys::write_shortcut_label_refs(out, prefix_strokes.iter(), platform);
                out.push_str(" ...");
                true
            }
            Some(ChordFeedback::Unbound { prefix, second }) => {
                out.push('(');
                super::keys::write_shortcut_label_refs(out, prefix.iter(), platform);
                out.push_str(", ");
                super::keys::write_shortcut_label_refs(out, std::iter::once(second), platform);
                out.push_str(") is not a command");
                true
            }
            Some(ChordFeedback::Cancelled) | None => false,
        }
    }

    /// Clears any retained unbound or cancelled chord feedback for `(surface, seat)`.
    pub fn clear_chord_feedback(&mut self, surface: NodeId, seat: SeatId) -> bool {
        self.input.keymap.clear_seat_feedback(surface, seat)
    }

    /// The earliest live prefix in input order.
    pub fn pending_key_chord(&self) -> Option<PendingKeyChord<'_>> {
        self.pending_key_chords().next()
    }

    /// Live prefixes, with at most one per seat and context domain.
    pub fn pending_key_chords(&self) -> impl Iterator<Item = PendingKeyChord<'_>> {
        let keymap = &self.input.keymap;
        keymap
            .pending
            .iter()
            .filter(|pending| self.pending_chord_is_live(pending))
            .map(|pending| PendingKeyChord {
                surface: pending.context.surface,
                seat: pending.context.seat,
                domain: pending.context.domain(),
                strokes: &pending.strokes,
                fallback_action: pending
                    .fallback
                    .as_ref()
                    .and_then(|fallback| self.pending_binding(fallback.matched.id, pending))
                    .map(|binding| binding.spec.action),
                remaining_seconds: pending.deadline.saturating_sub(keymap.now()).as_secs_f32(),
            })
    }

    pub(crate) fn reset_key_chord(&mut self) {
        self.discard_key_chords(|_, _| true);
    }

    /// Cancels pending key prefixes on this surface after the host consumes input.
    pub fn cancel_key_chord(&mut self, surface: NodeId) -> bool {
        self.cancel_key_chords_matching(|_, context| context.surface == surface)
    }

    /// Cancels pending prefixes for the seat whose input was consumed on this surface.
    pub fn cancel_key_chord_for_seat(&mut self, surface: NodeId, seat: SeatId) -> bool {
        self.cancel_key_chord_for_mount(surface, seat, None)
    }

    pub(crate) fn cancel_key_chords_on_seat(&mut self, root: NodeId, seat: SeatId) {
        self.discard_key_chords(|_, pending| {
            (pending.context.surface, pending.context.seat) == (root, seat)
        });
    }

    pub(crate) fn retire_keymap_seat(&mut self, seat: SeatId) {
        self.discard_key_chords(|_, pending| pending.context.seat == seat);
        let before = self.input.keymap.feedback.len();
        self.input
            .keymap
            .feedback
            .retain(|entry| entry.seat.seat != seat);
        if self.input.keymap.feedback.len() != before {
            self.input.keymap.bump_chord_revision();
        }
    }

    pub(super) fn cancel_key_chord_for_mount(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        mount: Option<NodeId>,
    ) -> bool {
        self.cancel_key_chords_matching(|tree, context| {
            context.surface == surface
                && context.seat == seat
                && mount.is_none_or(|mount| tree.mount_scope(context.target) == Some(mount))
        })
    }

    fn cancel_key_chords_matching(
        &mut self,
        matches: impl Fn(&Self, &CommandContext) -> bool,
    ) -> bool {
        let mut cancelled_seats: SmallVec<[(NodeId, SeatId); 2]> = SmallVec::new();
        self.retain_key_chords(|tree, pending| {
            let remove = matches(tree, &pending.context);
            if remove && tree.pending_chord_is_live(pending) {
                let key = (pending.context.surface, pending.context.seat);
                if !cancelled_seats.contains(&key) {
                    cancelled_seats.push(key);
                }
            }
            !remove
        });
        for &(surface, seat) in &cancelled_seats {
            let stamp = self.seat_stamp(seat);
            self.input
                .keymap
                .set_seat_feedback(surface, stamp, StoredChordFeedback::Cancelled);
        }
        !cancelled_seats.is_empty()
    }

    pub(crate) fn prune_key_chord(&mut self) -> bool {
        let mut changed = false;
        for index in (0..self.input.keymap.pending.len()).rev() {
            let context_live = self.chord_route_live(&self.input.keymap.pending[index].context);
            if !context_live {
                let removed = self.remove_pending_chord(index);
                self.request_anim_frame(removed.context.surface);
                changed = true;
                continue;
            }
            let len = self.input.keymap.pending[index].candidates.len();
            let mut write = 0;
            for read in 0..len {
                let id = self.input.keymap.pending[index].candidates[read];
                if self
                    .pending_binding(id, &self.input.keymap.pending[index])
                    .is_some()
                {
                    self.input.keymap.pending[index].candidates[write] = id;
                    write += 1;
                }
            }
            let candidates_shrunk = write < len;
            self.input.keymap.pending[index].candidates.truncate(write);
            let fallback_dropped = self.input.keymap.pending[index]
                .fallback
                .as_ref()
                .is_some_and(|fallback| {
                    self.pending_binding(fallback.matched.id, &self.input.keymap.pending[index])
                        .is_none()
                });
            if fallback_dropped {
                self.input.keymap.pending[index].fallback = None;
            }
            if self.input.keymap.pending[index].candidates.is_empty()
                && self.input.keymap.pending[index].fallback.is_none()
            {
                let removed = self.remove_pending_chord(index);
                self.request_anim_frame(removed.context.surface);
                changed = true;
            } else if candidates_shrunk || fallback_dropped {
                self.input.keymap.bump_chord_revision();
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn cancel_key_chord_in_route(&mut self, node: NodeId) {
        self.discard_key_chords(|tree, pending| {
            let context = &pending.context;
            context.focus() == Some(node)
                || context.surface == node
                || tree.keymap_ancestors(context).any(|routed| node == routed)
        });
    }

    fn discard_key_chords(&mut self, remove: impl Fn(&Self, &PendingChord) -> bool) {
        self.retain_key_chords(|tree, pending| !remove(tree, pending));
    }

    fn remove_pending_chord(&mut self, index: usize) -> PendingChord {
        let mut removed = self.input.keymap.pending.remove(index);
        let candidates = std::mem::take(&mut removed.candidates);
        self.input.keymap.recycle_candidates(candidates);
        self.input.keymap.bump_chord_revision();
        removed
    }

    fn retain_key_chords(&mut self, mut retain: impl FnMut(&Self, &PendingChord) -> bool) -> bool {
        let mut changed = false;
        for index in (0..self.input.keymap.pending.len()).rev() {
            if !retain(self, &self.input.keymap.pending[index]) {
                let removed = self.remove_pending_chord(index);
                self.request_anim_frame(removed.context.surface);
                changed = true;
            }
        }
        changed
    }

    pub(super) fn retire_keymap_node(&mut self, node: NodeId) {
        self.input.keymap.contexts.remove(node);
        self.uninstall_keymap(node);
        self.input.keymap.commands.retire_context_node(node);
        self.scope_tree.unregister(node, ScopeKind::KeyContext);
        self.cancel_key_chord_in_route(node);
        self.prune_key_chord();
        let before = self.input.keymap.feedback.len();
        self.input
            .keymap
            .feedback
            .retain(|entry| entry.surface != node);
        if self.input.keymap.feedback.len() != before {
            self.input.keymap.bump_chord_revision();
        }
    }

    // Route membership needs no visited set. Only ranking candidates requires
    // deduplication when several portal openers share ancestors.
    fn keymap_ancestors(&self, context: &CommandContext) -> impl Iterator<Item = NodeId> {
        let surface = context.surface;
        successors(Some(context), |context| context.opener()).flat_map(move |context| {
            self.routed_ancestors(surface, context.target)
                .take_while(move |&node| node != surface)
        })
    }

    fn keymap_route(&self, context: &CommandContext) -> impl Iterator<Item = NodeId> {
        let mut visited = InputPath::new();
        self.keymap_ancestors(context)
            .filter(move |&node| {
                if visited.contains(&node) {
                    return false;
                }
                visited.push(node);
                true
            })
            .chain(std::iter::once(context.surface))
    }

    fn key_candidates<'tree, 'context>(
        &'tree self,
        source: ShortcutSource<'tree>,
        context: &'context CommandContext,
        validated: bool,
        editing: bool,
    ) -> impl Iterator<Item = Candidate<'tree>> + use<'tree, 'context> {
        let ShortcutSource { map, commands, .. } = source;
        // An overlay can display a route captured before it opened. Never widen
        // a scoped snapshot when the current blocker belongs to another opening.
        let boundary = context.layer.map(|layer| {
            self.shortcut_boundary(context.surface, Some(context.target))
                .filter(|&root| self.scope_contains(root, layer))
                .unwrap_or(layer)
        });
        let in_scope = move |node| {
            context.global_shortcuts || boundary.is_some_and(|root| self.scope_contains(root, node))
        };
        let build =
            move |binding: &'tree KeyBinding, id: BindingId, mount_depth, unscoped, registered| {
                if editing && !binding.allow_in_text_input
                    || context.route() == CommandRoute::Hover
                        && binding.route != KeyRoutePolicy::HoverThenFocus
                {
                    return None;
                }
                if !map.when_matches(binding, context)
                    || !validated && binding.when.is_some() && !context.is_valid_in(self)
                {
                    return None;
                }
                let unscoped = match binding.route {
                    KeyRoutePolicy::Global => true,
                    KeyRoutePolicy::Window => context.route() != CommandRoute::Hover,
                    KeyRoutePolicy::Focus
                    | KeyRoutePolicy::HoverThenFocus
                    | KeyRoutePolicy::Scope => unscoped,
                };
                let depth = match &binding.context {
                    Some(tag) => context
                        .tags
                        .iter()
                        .zip(&context.tag_sources)
                        .position(|(candidate, source)| {
                            candidate == tag
                                && (matches!(
                                    binding.route,
                                    KeyRoutePolicy::Global | KeyRoutePolicy::Window
                                ) || in_scope(source.0))
                        })
                        .map(|index| context.tags.len() - index)?,
                    None if unscoped => 0,
                    None => return None,
                };
                if registered && commands.get(binding.action).is_none() {
                    return None;
                }
                Some(Candidate {
                    id,
                    binding,
                    chord: binding.effective_chord(commands),
                    score: (binding.layer, depth, Reverse(mount_depth), id.position()),
                })
            };
        let host =
            map.commands
                .host_bindings
                .iter()
                .enumerate()
                .filter_map(move |(position, host)| {
                    build(
                        &host.binding,
                        BindingId::Host(position),
                        usize::MAX,
                        context.global_shortcuts,
                        host.registered,
                    )
                });
        let mounted = self
            .keymap_route(context)
            .enumerate()
            .filter_map(move |(depth, node)| {
                let installed = map
                    .mounts
                    .get(&node)
                    .filter(|installed| installed.is_live())?;
                let unscoped = in_scope(node);
                Some((depth, node, installed, unscoped))
            })
            .flat_map(move |(depth, node, installed, unscoped)| {
                installed
                    .bindings
                    .iter()
                    .enumerate()
                    .filter_map(move |(position, binding)| {
                        build(
                            binding,
                            BindingId::Mount {
                                root: node,
                                revision: installed.revision,
                                position,
                            },
                            depth,
                            unscoped,
                            true,
                        )
                    })
            });
        host.chain(mounted)
    }

    pub(super) fn declared_shortcuts<'tree>(
        &'tree self,
        context: &CommandContext,
        args: Option<&UiValue>,
    ) -> impl Iterator<Item = (ActionId, &'tree KeyChord)> {
        let map = &self.input.keymap;
        let mounted = self
            .keymap_route(context)
            .filter_map(|node| map.mounts.get(&node).filter(|keys| keys.is_live()))
            .flat_map(|keys| keys.bindings.iter().rev());
        let host = map
            .commands
            .host_bindings
            .iter()
            .rev()
            .map(|host| &host.binding);
        mounted
            .chain(host)
            .filter(move |binding| binding.args.as_ref() == args)
            .map(|binding| (binding.action, binding.effective_chord(&map.commands)))
    }

    /// Returns the highest-priority usable shortcut for this command in the captured route.
    pub fn effective_command_shortcut<'a>(
        &'a self,
        action: ActionId,
        context: &CommandContext,
    ) -> Option<&'a KeyChord> {
        if self.commands().get(action).is_none() || !context.is_valid_in(self) {
            return None;
        }
        let mut scratch = ShortcutScratch::default();
        self.shortcut_winners(
            self.shortcut_source(),
            context,
            &mut scratch,
            &mut |binding| (self.binding_invocation(binding, context).0, true),
        )
        .find_map(|(winner, chord)| (winner == action).then_some(chord))
    }

    // Determine ownership before filtering by the requested action and arguments.
    // A disabled complete stroke consumes its key. A disabled prefix can consume
    // hover input but cannot compete for a later stroke on the same route.
    pub(super) fn shortcut_winners<'tree, 'scratch>(
        &'tree self,
        source: ShortcutSource<'tree>,
        context: &CommandContext,
        scratch: &'scratch mut ShortcutScratch,
        evaluate: &mut dyn FnMut(&KeyBinding) -> (CommandAvailability, bool),
    ) -> impl Iterator<Item = (ActionId, &'tree KeyChord)> + use<'tree, 'scratch> {
        let ShortcutSource {
            map,
            commands,
            platform,
            show_disabled,
        } = source;
        let binding = move |id| {
            let spec = map.binding(id)?.spec;
            Some((spec.action, spec.effective_chord(commands)))
        };
        let ShortcutScratch {
            candidates,
            hover_claims,
        } = scratch;
        hover_claims.clear();
        candidates.clear();
        let surface = context.surface;
        let seat = context.seat;
        if self.shortcuts_accept_input(surface, seat) {
            // A palette's search field and hovered results belong to the overlay,
            // not the captured route whose focus will be restored on selection.
            let current_focus = context.focus() == self.focused_for_seat(seat);
            let editing = current_focus && self.shortcut_is_editing(surface, seat);
            if let Some(hover) = self.shortcut_hover_context(
                map,
                surface,
                seat,
                context.focus(),
                None,
                current_focus
                    && context.route() == CommandRoute::Focus
                    && self.command_pointer_position(surface, seat).is_some(),
            ) {
                // Any non-hidden first stroke claims hover, including blocked prefixes.
                for candidate in self.key_candidates(source, &hover, false, editing) {
                    if self.probe_binding(candidate.binding, &hover).0
                        != CommandAvailability::Hidden
                    {
                        hover_claims.push(candidate.id);
                    }
                }
            }
            for candidate in self.key_candidates(source, context, true, editing) {
                let first = &candidate.chord.0[0];
                if first.stroke.key.is_gamepad() {
                    if context.route() == CommandRoute::Hover {
                        continue;
                    }
                } else if hover_claims
                    .iter()
                    .filter_map(|&id| binding(id))
                    .any(|(_, chord)| chord.0[0].matches(platform, &first.resolved(platform)))
                {
                    continue;
                }
                let (availability, matches_args) = evaluate(candidate.binding);
                if availability == CommandAvailability::Hidden
                    || candidate.chord.0.len() > 1 && !can_extend(&availability)
                {
                    continue;
                }
                candidates.push(RankedBinding {
                    id: candidate.id,
                    score: candidate.score,
                    display: matches_args
                        && (show_disabled || availability == CommandAvailability::Enabled),
                });
            }
            candidates.sort_unstable_by_key(|candidate| Reverse(candidate.score));
        }
        (0..candidates.len()).filter_map(move |index| {
            let candidate = candidates[index];
            if !candidate.display {
                return None;
            }
            let (action, chord) = binding(candidate.id)?;
            let shadowed = candidates[..index]
                .iter()
                .filter_map(|higher| binding(higher.id))
                .any(|(_, other)| {
                    other.0.len() == chord.0.len()
                        && other.0.iter().zip(&chord.0).all(|(higher, lower)| {
                            higher.matches(platform, &lower.resolved(platform))
                        })
                });
            (!shadowed).then_some((action, chord))
        })
    }

    fn probe_binding<'a>(
        &'a self,
        binding: &'a KeyBinding,
        context: &CommandContext,
    ) -> (CommandAvailability, Option<Cow<'a, UiValue>>) {
        if self.commands().get(binding.action).is_some() {
            return self.evaluate_shortcut_command(binding.action, context, binding.args.as_ref());
        }
        if let Err(reason) = self.validate_command_context(context) {
            return (CommandAvailability::Disabled { reason }, None);
        }
        self.binding_invocation(binding, context)
    }

    fn probe_keymap_into(
        &self,
        context: &CommandContext,
        previous: Option<&PendingChord>,
        stroke: &KeyStroke,
        repeat: bool,
        editing: bool,
        longer: ChordCandidates,
    ) -> ShortcutProbe {
        let platform = self.shortcut_platform();
        let prefix_len = previous.map_or(0, |pending| pending.strokes.len());
        let mut probe = ShortcutProbe {
            longer,
            complete: None,
            blocked_prefix: None,
        };
        probe.longer.clear();
        let mut complete_score = None;
        let mut blocked_score = None;
        for candidate in self.key_candidates(self.shortcut_source(), context, false, editing) {
            let len = candidate.chord.0.len();
            if repeat && (len != 1 || !candidate.binding.repeat)
                || len <= prefix_len
                || !candidate.chord.0[prefix_len].matches(platform, stroke)
                || previous.is_some_and(|pending| !pending.candidates.contains(&candidate.id))
            {
                continue;
            }
            let explicit_args = candidate.binding.args.as_ref();
            let (availability, args) = self.probe_binding(candidate.binding, context);
            if previous.is_none() && availability == CommandAvailability::Hidden {
                continue;
            }
            if len > prefix_len + 1 {
                if can_extend(&availability) {
                    probe.longer.push(candidate.id);
                } else if blocked_score.is_none_or(|score| score <= candidate.score) {
                    blocked_score = Some(candidate.score);
                    probe.blocked_prefix = Some(availability);
                }
            } else if complete_score.is_none_or(|score| score <= candidate.score) {
                complete_score = Some(candidate.score);
                probe.complete = Some(ShortcutMatch {
                    id: candidate.id,
                    availability,
                    args: args
                        .or(explicit_args.map(Cow::Borrowed))
                        .map(Cow::into_owned),
                });
            }
        }
        probe
    }

    fn probe_keymap_matches(
        &self,
        context: &CommandContext,
        stroke: &KeyStroke,
        editing: bool,
    ) -> bool {
        let platform = self.shortcut_platform();
        for candidate in self.key_candidates(self.shortcut_source(), context, false, editing) {
            if candidate.chord.0.is_empty() || !candidate.chord.0[0].matches(platform, stroke) {
                continue;
            }
            let (availability, _) = self.probe_binding(candidate.binding, context);
            if availability != CommandAvailability::Hidden {
                return true;
            }
        }
        false
    }

    /// Checks whether a nonrepeating key should reach the keymap before a controller default.
    pub fn keymap_precedes_default(&self, context: InputContext<'_>, stroke: &KeyStroke) -> bool {
        let InputContext { surface, seat, .. } = context;
        let map = &self.input.keymap;
        if map.commands.host_bindings.is_empty() && map.mounts.is_empty()
            || !self.shortcuts_accept_input(surface, seat)
        {
            return false;
        }
        if self
            .pending_key_chords()
            .any(|pending| (pending.surface, pending.seat) == (surface, seat))
        {
            return true;
        }
        let allowed = |id| self.can_interact_for_seat(surface, seat, id, Interaction::Focus);
        let focus = self.focused_for_seat(seat).filter(|&id| allowed(id));
        let target = focus
            .or_else(|| self.focus_trap(surface, seat))
            .unwrap_or(surface);
        if !allowed(target) {
            return false;
        }
        let editing = self.shortcut_is_editing(surface, seat);
        let hover_compatible =
            !stroke.key.is_gamepad() && self.command_pointer_position(surface, seat).is_some();
        self.shortcut_hover_context(
            map,
            surface,
            seat,
            focus,
            context.hit_filter,
            hover_compatible,
        )
        .into_iter()
        .chain(std::iter::once_with(|| {
            self.command_context_for_route(surface, seat, focus, target, CommandRoute::Focus)
        }))
        .any(|context| self.probe_keymap_matches(&context, stroke, editing))
    }

    fn shortcut_hover_context(
        &self,
        map: &Keymap,
        surface: NodeId,
        seat: SeatId,
        focus: Option<NodeId>,
        hit_filter: Option<&HitFilter<'_>>,
        hover_compatible: bool,
    ) -> Option<CommandContext> {
        (map.has_hover_bindings()
            && hover_compatible
            && self.global_shortcuts_allowed(surface, focus))
        .then(|| self.command_pointer_target(surface, seat, hit_filter))
        .flatten()
        .map(|hover| {
            self.command_context_for_route(surface, seat, focus, hover, CommandRoute::Hover)
        })
    }

    pub(super) fn dispatch_pending_keymap(
        &mut self,
        surface: NodeId,
        focus: Option<NodeId>,
        target: NodeId,
        stroke: &KeyStroke,
        repeat: bool,
        hit_filter: Option<&HitFilter<'_>>,
    ) -> Option<RoutingVerdict> {
        if stroke.key.is_modifier() || self.input.keymap.pending.is_empty() {
            return None;
        }
        let seat = self.event_seat();
        if !self.shortcuts_accept_input(surface, seat) {
            self.cancel_key_chord_for_mount(surface, seat, None);
            return None;
        }
        let hover_compatible =
            !stroke.key.is_gamepad() && self.command_pointer_position(surface, seat).is_some();
        if !hover_compatible {
            self.discard_key_chords(|_, pending| {
                pending.context.surface == surface
                    && pending.context.seat == seat
                    && pending.context.route() == CommandRoute::Hover
            });
        }
        let map = &self.input.keymap;
        if map.pending.is_empty() || map.commands.host_bindings.is_empty() && map.mounts.is_empty()
        {
            return None;
        }
        let editing = self.shortcut_is_editing(surface, seat);
        let hover =
            self.shortcut_hover_context(map, surface, seat, focus, hit_filter, hover_compatible);
        // Resolve the current domain before selecting a prefix, then continue that prefix
        // against its first-stroke snapshot even if the focus or pointer moved within the domain.
        let index_for = |context: &CommandContext, hover_only: bool| {
            self.input.keymap.pending.iter().position(|pending| {
                pending.context.surface == surface
                    && pending.context.seat == seat
                    && pending.context.domain() == context.domain()
                    && (!hover_only || pending.context.route() == CommandRoute::Hover)
            })
        };
        let index = hover
            .as_ref()
            .and_then(|context| index_for(context, true))
            .or_else(|| {
                let context = self.command_context_for_route(
                    surface,
                    seat,
                    focus,
                    target,
                    CommandRoute::Focus,
                );
                index_for(&context, false)
            })?;

        let pending = &self.input.keymap.pending[index];
        let target = (pending.context.target(), pending.context.route());
        if !self.pending_chord_is_live(pending) {
            let _ = self.remove_pending_chord(index);
            self.request_anim_frame(surface);
            self.input.shortcut_availability = Some(CommandAvailability::Disabled { reason: None });
            return Some(self.trace_keymap_route(surface, target, RoutingVerdict::Command));
        }
        if repeat {
            let matched = pending
                .strokes
                .last()
                .is_some_and(|last| last.matches(stroke));
            return matched
                .then(|| self.trace_keymap_route(surface, target, RoutingVerdict::ChordPrefix));
        }
        let scratch = self.input.keymap.take_candidates();
        let probe = {
            let pending = &self.input.keymap.pending[index];
            self.probe_keymap_into(
                &pending.context,
                Some(pending),
                stroke,
                false,
                editing,
                scratch,
            )
        };
        if !probe.longer.is_empty() {
            let live_prev_fallback = self.input.keymap.pending[index]
                .fallback
                .as_ref()
                .is_some_and(|fallback| {
                    self.pending_binding(fallback.matched.id, &self.input.keymap.pending[index])
                        .is_some()
                });
            let next_fallback = if let Some(matched) = probe.complete {
                Some(PendingFallback {
                    matched,
                    source: stroke_change_source(stroke),
                })
            } else if live_prev_fallback {
                self.input.keymap.pending[index].fallback.take()
            } else {
                None
            };
            let has_fallback = next_fallback.is_some();
            let next_deadline = self
                .input
                .keymap
                .now()
                .saturating_add(self.input.keymap.chord_timeout(has_fallback));
            let old_candidates = {
                let pending = &mut self.input.keymap.pending[index];
                pending.strokes.push(stroke.clone());
                pending.fallback = next_fallback;
                pending.deadline = next_deadline;
                std::mem::replace(&mut pending.candidates, probe.longer)
            };
            self.input.keymap.recycle_candidates(old_candidates);
            self.input.keymap.bump_chord_revision();
            self.request_anim_frame(surface);
            return Some(self.trace_keymap_route(surface, target, RoutingVerdict::ChordPrefix));
        }
        let ShortcutProbe {
            longer,
            complete,
            blocked_prefix,
        } = probe;
        self.input.keymap.recycle_candidates(longer);
        let pending = self.remove_pending_chord(index);
        self.request_anim_frame(surface);
        if complete.is_some() || blocked_prefix.is_some() {
            self.input.keymap.clear_seat_feedback(surface, seat);
            let verdict = self.finish_shortcut(
                complete,
                blocked_prefix,
                &pending.context,
                stroke_change_source(stroke),
            );
            return Some(self.trace_keymap_route(surface, target, verdict));
        }
        let stamp = self.seat_stamp(seat);
        match self.input.keymap.policy.miss_policy {
            ChordMissPolicy::ConsumeAndReport => {
                self.input.keymap.set_seat_feedback(
                    surface,
                    stamp,
                    StoredChordFeedback::Unbound {
                        prefix: pending.strokes,
                        second: stroke.clone(),
                    },
                );
                self.input.shortcut_availability =
                    Some(CommandAvailability::Disabled { reason: None });
                Some(self.trace_keymap_route(surface, target, RoutingVerdict::Command))
            }
            ChordMissPolicy::FlushFallbackThenConsume => {
                if let Some(fallback) = pending.fallback.as_ref().filter(|fallback| {
                    self.pending_binding(fallback.matched.id, &pending)
                        .is_some()
                }) {
                    self.input.keymap.clear_seat_feedback(surface, seat);
                    self.input.shortcut_availability = Some(self.fire_shortcut(
                        &fallback.matched,
                        &pending.context,
                        fallback.source,
                    ));
                } else {
                    self.input.keymap.set_seat_feedback(
                        surface,
                        stamp,
                        StoredChordFeedback::Unbound {
                            prefix: pending.strokes,
                            second: stroke.clone(),
                        },
                    );
                    self.input.shortcut_availability =
                        Some(CommandAvailability::Disabled { reason: None });
                }
                Some(self.trace_keymap_route(surface, target, RoutingVerdict::Command))
            }
            ChordMissPolicy::Replay => {
                self.input.keymap.clear_seat_feedback(surface, seat);
                None
            }
        }
    }

    pub(super) fn dispatch_fresh_keymap(
        &mut self,
        surface: NodeId,
        focus: Option<NodeId>,
        target: NodeId,
        stroke: &KeyStroke,
        repeat: bool,
        hit_filter: Option<&HitFilter<'_>>,
    ) -> Option<RoutingVerdict> {
        if stroke.key.is_modifier() {
            return None;
        }
        let seat = self.event_seat();
        if !self.shortcuts_accept_input(surface, seat) {
            self.cancel_key_chord_for_mount(surface, seat, None);
            return None;
        }
        let hover_compatible =
            !stroke.key.is_gamepad() && self.command_pointer_position(surface, seat).is_some();
        if !hover_compatible {
            self.discard_key_chords(|_, pending| {
                pending.context.surface == surface
                    && pending.context.seat == seat
                    && pending.context.route() == CommandRoute::Hover
            });
        }
        let map = &self.input.keymap;
        if map.commands.host_bindings.is_empty() && map.mounts.is_empty() {
            return None;
        }
        let editing = self.shortcut_is_editing(surface, seat);
        let hover =
            self.shortcut_hover_context(map, surface, seat, focus, hit_filter, hover_compatible);
        if let Some(context) = hover {
            let scratch = self.input.keymap.take_candidates();
            let probe = self.probe_keymap_into(&context, None, stroke, repeat, editing, scratch);
            if probe.matched() {
                return Some(self.claim_shortcut(probe, context, stroke));
            }
            self.input.keymap.recycle_candidates(probe.longer);
        }
        let context =
            self.command_context_for_route(surface, seat, focus, target, CommandRoute::Focus);
        let scratch = self.input.keymap.take_candidates();
        let probe = self.probe_keymap_into(&context, None, stroke, repeat, editing, scratch);
        if probe.matched() {
            Some(self.claim_shortcut(probe, context, stroke))
        } else {
            self.input.keymap.recycle_candidates(probe.longer);
            None
        }
    }

    fn trace_keymap_route(
        &mut self,
        surface: NodeId,
        (target, route): (NodeId, CommandRoute),
        verdict: RoutingVerdict,
    ) -> RoutingVerdict {
        if self.is_tracing() {
            if route == CommandRoute::Hover {
                self.trace_hit_path(surface, Some(target));
            }
            if self
                .input
                .shortcut_availability
                .as_ref()
                .is_some_and(|state| *state != CommandAvailability::Enabled)
            {
                self.trace_decision(RoutingReason::Ineligible, Some(target), Some(target));
            } else {
                self.trace_decision(RoutingReason::Routed, None, Some(target));
            }
        }
        verdict
    }

    fn claim_shortcut(
        &mut self,
        probe: ShortcutProbe,
        context: CommandContext,
        stroke: &KeyStroke,
    ) -> RoutingVerdict {
        let surface = context.surface;
        let seat = context.seat;
        let target = (context.target(), context.route());
        let source = stroke_change_source(stroke);
        let ShortcutProbe {
            longer,
            complete,
            blocked_prefix,
        } = probe;
        if longer.is_empty() {
            self.input.keymap.recycle_candidates(longer);
            self.input.keymap.clear_seat_feedback(surface, seat);
            let verdict = self.finish_shortcut(complete, blocked_prefix, &context, source);
            return self.trace_keymap_route(surface, target, verdict);
        }
        let Ok(timer) = self.reserve_mount_timer(context.target) else {
            self.input.keymap.recycle_candidates(longer);
            self.input.keymap.clear_seat_feedback(surface, seat);
            let verdict = self.finish_shortcut(complete, blocked_prefix, &context, source);
            return self.trace_keymap_route(surface, target, verdict);
        };
        self.discard_key_chords(|_, pending| {
            pending.context.seat == context.seat && pending.context.domain() == context.domain()
        });
        self.input.keymap.clear_seat_feedback(surface, seat);
        let timeout = self.input.keymap.chord_timeout(complete.is_some());
        let deadline = self.input.keymap.now().saturating_add(timeout);
        self.note(surface, Caps::INPUT);
        self.input.keymap.pending.push(PendingChord {
            context,
            _timer: timer,
            strokes: smallvec![stroke.clone()],
            fallback: complete.map(|matched| PendingFallback { matched, source }),
            deadline,
            candidates: longer,
        });
        self.input.keymap.bump_chord_revision();
        self.request_anim_frame(surface);
        self.trace_keymap_route(surface, target, RoutingVerdict::ChordPrefix)
    }

    fn finish_shortcut(
        &mut self,
        complete: Option<ShortcutMatch>,
        blocked_prefix: Option<CommandAvailability>,
        context: &CommandContext,
        source: ChangeSource,
    ) -> RoutingVerdict {
        self.input.shortcut_availability = Some(if let Some(matched) = complete {
            self.fire_shortcut(&matched, context, source)
        } else {
            blocked_prefix.unwrap_or(CommandAvailability::Disabled { reason: None })
        });
        RoutingVerdict::Command
    }

    fn pending_binding<'tree>(
        &'tree self,
        id: BindingId,
        pending: &PendingChord,
    ) -> Option<Binding<'tree>> {
        if let BindingId::Host(position) = id
            && self
                .input
                .keymap
                .commands
                .host_bindings
                .get(position)?
                .focus_bound
            && self.focused_for_seat(pending.context.seat) != pending.context.focus()
        {
            return None;
        }
        let binding = self.input.keymap.live_binding(id, &pending.context)?;
        (binding.spec.allow_in_text_input
            || !self.shortcut_is_editing(pending.context.surface, pending.context.seat))
        .then_some(binding)
    }

    fn chord_route_live(&self, context: &CommandContext) -> bool {
        self.shortcuts_accept_input(context.surface, context.seat)
            && self
                .input_route_policy_for_seat(context.surface, context.seat, context.target)
                .allows_ui()
            && self.global_shortcuts_allowed(context.surface, Some(context.target))
                == context.global_shortcuts
            && self.can_restore_command_target(context.surface, context.target, &[])
            && context.is_valid_in(self)
    }

    fn pending_chord_is_live(&self, pending: &PendingChord) -> bool {
        self.chord_route_live(&pending.context)
            && pending
                .candidates
                .iter()
                .copied()
                .chain(
                    pending
                        .fallback
                        .as_ref()
                        .map(|fallback| fallback.matched.id),
                )
                .any(|id| self.pending_binding(id, pending).is_some())
    }

    fn fire_shortcut(
        &mut self,
        matched: &ShortcutMatch,
        context: &CommandContext,
        source: ChangeSource,
    ) -> CommandAvailability {
        if matched.availability != CommandAvailability::Enabled {
            return matched.availability.clone();
        }
        let Some(binding) = self.input.keymap.live_binding(matched.id, context) else {
            return CommandAvailability::Disabled { reason: None };
        };
        let _owner = match binding.owner {
            Some(owner) => {
                let Some(owner) = owner.upgrade() else {
                    return CommandAvailability::Disabled { reason: None };
                };
                Some(owner)
            }
            None => None,
        };
        let action = binding.spec.action;
        let args = matched.args.as_ref();
        if binding.registered {
            return self.execute_shortcut_command(
                action,
                context,
                InvocationArgs::Resolved(args),
                source,
            );
        }
        if let Err(reason) = self.validate_command_context(context) {
            return CommandAvailability::Disabled { reason };
        }
        if !self.can_restore_command_target(context.surface, context.target, &[])
            || !self.accepts_trigger_payload(context.target, args)
        {
            return CommandAvailability::Disabled { reason: None };
        }
        self.with_input_origin(context.surface, context.seat, |tree| {
            tree.emit_trigger(context.target, action, args.cloned(), source, context.seat);
        });
        CommandAvailability::Enabled
    }

    /// Supplies monotonic time since a fixed host epoch and resolves expired prefixes.
    /// Once the host supplies this clock, animation steps no longer advance shortcut time.
    #[must_use]
    pub fn advance_keymap_clock(&mut self, elapsed: Duration) -> bool {
        self.sample_keymap_clock(elapsed);
        self.resolve_keymap_deadlines()
    }

    /// Samples the frame clock's time domain without resolving queued prefixes.
    pub fn sample_keymap_time(&mut self, monotonic_ns: u64) {
        self.sample_keymap_clock(Duration::from_nanos(monotonic_ns));
    }

    /// Resolves prefixes due at the sampled time before frame publication.
    #[must_use]
    pub fn resolve_keymap_deadlines(&mut self) -> bool {
        self.prune_key_chord() | self.expire_key_chords()
    }

    fn sample_keymap_clock(&mut self, elapsed: Duration) {
        let map = &mut self.input.keymap;
        if map.host_time.is_none() {
            let had_pending = !map.pending.is_empty();
            for pending in &mut map.pending {
                pending.deadline = elapsed.saturating_add(pending.deadline);
            }
            if had_pending {
                map.bump_chord_revision();
            }
        }
        map.host_time = Some(map.now().max(elapsed));
    }

    /// The next timeout in units of the host clock supplied to `advance_keymap_clock`.
    pub fn key_chord_deadline(&self) -> Option<Duration> {
        let map = &self.input.keymap;
        map.host_time?;
        map.pending
            .iter()
            .filter(|pending| self.pending_chord_is_live(pending))
            .map(|pending| pending.deadline)
            .min()
    }

    pub(crate) fn shortcut_wake_deadline(&self, root: NodeId, monotonic_ns: u64) -> Option<u64> {
        let map = &self.input.keymap;
        let deadline = map
            .pending
            .iter()
            .filter(|pending| {
                pending.context.surface == root && self.pending_chord_is_live(pending)
            })
            .map(|pending| pending.deadline)
            .min()?;
        let deadline = if map.host_time.is_some() {
            deadline
        } else {
            Duration::from_nanos(monotonic_ns).saturating_add(deadline)
        };
        Some(u64::try_from(deadline.as_nanos()).unwrap_or(u64::MAX))
    }

    pub(crate) fn keymap_needs_frame(&self) -> bool {
        self.input.keymap.host_time.is_none() && self.pending_key_chord().is_some()
    }

    pub(crate) fn tick_keymap(&mut self, dt: f32) -> bool {
        let map = &mut self.input.keymap;
        if map.host_time.is_some() {
            return self.resolve_keymap_deadlines();
        }
        let dt = Duration::try_from_secs_f32(dt).unwrap_or(Duration::MAX);
        for pending in &mut map.pending {
            pending.deadline = pending.deadline.saturating_sub(dt);
        }
        self.prune_key_chord();
        self.expire_key_chords() || self.keymap_needs_frame()
    }

    fn expire_key_chords(&mut self) -> bool {
        let mut changed = false;
        let now = self.input.keymap.now();
        while let Some(index) = self
            .input
            .keymap
            .pending
            .iter()
            .position(|pending| pending.deadline <= now)
        {
            let pending = self.remove_pending_chord(index);
            if self.pending_chord_is_live(&pending)
                && let Some(fallback) = pending.fallback.as_ref().filter(|fallback| {
                    self.pending_binding(fallback.matched.id, &pending)
                        .is_some()
                })
            {
                self.input.shortcut_availability =
                    Some(self.fire_shortcut(&fallback.matched, &pending.context, fallback.source));
            }
            self.request_anim_frame(pending.context.surface);
            changed = true;
        }
        changed
    }
}
