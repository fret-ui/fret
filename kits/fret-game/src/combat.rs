//! Hostless combat HUD state and paint projections.

use std::{collections::VecDeque, num::NonZeroU64};

use fret_base::RowKey;
use fret_core::{NavDirection, UiValue};

use crate::{seconds, stack::InputRoutePolicy, unit};

/// Health threshold marked on one layer of the boss bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BossPhaseNotch {
    /// Total remaining hit points at the phase transition.
    pub remaining_hp: u64,
    /// Position in the owning layer, from empty (0) to full (1).
    pub position: f32,
    stack_count: u64,
}

/// Current boss bar values and the thresholds on the visible layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BossPhaseBarProjection<'a> {
    stack_count: u64,
    fill: f32,
    phase_notches: &'a [BossPhaseNotch],
    stagger: f32,
    combo_damage: u64,
}

impl<'a> BossPhaseBarProjection<'a> {
    /// Creates a projection of the visible health layer.
    pub const fn new(
        stack_count: u64,
        fill: f32,
        phase_notches: &'a [BossPhaseNotch],
        stagger: f32,
        combo_damage: u64,
    ) -> Self {
        Self {
            stack_count,
            fill,
            phase_notches,
            stagger,
            combo_damage,
        }
    }

    /// Includes the currently visible layer. Zero denotes an empty bar.
    pub const fn stack_count(&self) -> u64 {
        self.stack_count
    }

    /// Fraction of the current health layer still filled.
    pub const fn fill(&self) -> f32 {
        self.fill
    }

    /// Thresholds for the visible layer, in increasing position order.
    pub const fn phase_notches(&self) -> &'a [BossPhaseNotch] {
        self.phase_notches
    }

    /// Normalized progress toward staggering the boss.
    pub const fn stagger(&self) -> f32 {
        self.stagger
    }

    /// Accumulated hit damage since the last combo timeout.
    pub const fn combo_damage(&self) -> u64 {
        self.combo_damage
    }
}

/// An HP bar with a host-defined amount of HP per layer and an inactivity timer for combos.
#[derive(Debug)]
pub struct BossPhaseBar {
    hp_per_layer: NonZeroU64,
    remaining_hp: u64,
    phase_notches: Vec<BossPhaseNotch>,
    stagger: f32,
    combo_window: f32,
    combo_remaining: f32,
    combo_damage: u64,
}

impl BossPhaseBar {
    /// Phase thresholds are absolute remaining HP. The combo window is in seconds.
    pub fn new(
        hp_per_layer: NonZeroU64,
        phase_thresholds: impl IntoIterator<Item = u64>,
        combo_window: f32,
    ) -> Self {
        let mut phase_notches: Vec<_> = phase_thresholds
            .into_iter()
            .filter(|&hp| hp > 0)
            .map(|remaining_hp| {
                let (stack_count, position) = stacked_hp(remaining_hp, hp_per_layer);
                BossPhaseNotch {
                    remaining_hp,
                    position,
                    stack_count,
                }
            })
            .collect();
        phase_notches.sort_unstable_by_key(|notch| notch.remaining_hp);
        phase_notches.dedup_by_key(|notch| notch.remaining_hp);
        Self {
            hp_per_layer,
            remaining_hp: 0,
            phase_notches,
            stagger: 0.0,
            combo_window: seconds(combo_window),
            combo_remaining: 0.0,
            combo_damage: 0,
        }
    }

    /// Updates the displayed HP. Record scored hits separately with `record_damage`.
    pub fn set_hp(&mut self, remaining_hp: u64) {
        self.remaining_hp = remaining_hp;
    }

    /// Sets stagger progress, clamping the fraction to zero through one.
    pub fn set_stagger(&mut self, fraction: f32) {
        self.stagger = unit(fraction);
    }

    /// Each positive hit refreshes the combo window. A zero window disables accumulation.
    pub fn record_damage(&mut self, amount: u64) {
        if amount > 0 && self.combo_window > 0.0 {
            self.combo_damage = self.combo_damage.saturating_add(amount);
            self.combo_remaining = self.combo_window;
        }
    }

    /// Advances the inactivity timer in seconds and clears damage when it expires.
    pub fn tick(&mut self, dt: f32) {
        self.combo_remaining = (self.combo_remaining - seconds(dt)).max(0.0);
        if self.combo_remaining == 0.0 {
            self.combo_damage = 0;
        }
    }

    /// Returns the current layer fill, relevant notches and combo feedback.
    pub fn project(&self) -> BossPhaseBarProjection<'_> {
        let (stack_count, fill) = stacked_hp(self.remaining_hp, self.hp_per_layer);
        let start = self
            .phase_notches
            .partition_point(|notch| notch.stack_count < stack_count);
        let end = self
            .phase_notches
            .partition_point(|notch| notch.stack_count <= stack_count);
        BossPhaseBarProjection {
            stack_count,
            fill,
            phase_notches: &self.phase_notches[start..end],
            stagger: self.stagger,
            combo_damage: self.combo_damage,
        }
    }
}

fn stacked_hp(hp: u64, hp_per_layer: NonZeroU64) -> (u64, f32) {
    if hp == 0 {
        return (0, 0.0);
    }
    let hp_per_layer = hp_per_layer.get();
    let layer_index = (hp - 1) / hp_per_layer;
    let layer_hp = (hp - 1) % hp_per_layer + 1;
    (layer_index + 1, layer_hp as f32 / hp_per_layer as f32)
}

/// Keyed combat effect with priority and optional expiration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aura<K> {
    key: K,
    priority: i32,
    remaining: Option<f32>,
}

impl<K> Aura<K> {
    /// Creates a keyed effect with an optional lifetime in seconds.
    pub const fn new(key: K, priority: i32, remaining: Option<f32>) -> Self {
        Self {
            key,
            priority,
            remaining,
        }
    }

    /// Host identity used to update or remove the effect.
    pub const fn key(&self) -> &K {
        &self.key
    }

    /// Higher priorities come first. Equal priorities are ordered by key.
    pub const fn priority(&self) -> i32 {
        self.priority
    }

    /// Seconds until expiry, or `None` for a persistent aura.
    pub const fn remaining(&self) -> Option<f32> {
        self.remaining
    }
}

/// Visible combat effect and its expiration hint for the skin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuraProjection<'a, K> {
    aura: &'a Aura<K>,
    data_expiring: bool,
}

impl<'a, K> AuraProjection<'a, K> {
    /// Creates a view of an active effect.
    pub const fn new(aura: &'a Aura<K>, data_expiring: bool) -> Self {
        Self {
            aura,
            data_expiring,
        }
    }

    /// Borrows the active effect including its remaining lifetime.
    pub const fn aura(&self) -> &'a Aura<K> {
        self.aura
    }

    /// Whether the skin should publish `[data-expiring]` for this aura.
    pub const fn data_expiring(&self) -> bool {
        self.data_expiring
    }
}

/// Display tiers precede host priority, even at the extremes of the priority range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuraKind {
    /// Beneficial status effect.
    Buff,
    /// Harmful status effect without a dispel prompt.
    Debuff,
    /// Harmful effect that the player can dispel.
    DispellableDebuff,
}

#[derive(Debug)]
struct ActiveAura<K> {
    // Subdividing a frame must not round the remaining lifetime twice.
    seconds_left: f64,
    aura: Aura<K>,
    kind: AuraKind,
}

/// Orders active auras by tier, priority and key and projects a bounded visible strip.
#[derive(Debug)]
pub struct AuraStrip<K> {
    visible_limit: usize,
    expiring_threshold: f32,
    auras: Vec<ActiveAura<K>>,
}

impl<K> AuraStrip<K> {
    /// Timed auras at or below `expiring_threshold` seconds are expiring.
    pub fn new(visible_limit: usize, expiring_threshold: f32) -> Self {
        Self {
            visible_limit,
            expiring_threshold: seconds(expiring_threshold),
            auras: Vec::new(),
        }
    }

    /// Subtracts elapsed seconds and drops expired timed effects.
    pub fn tick(&mut self, dt: f32) {
        let dt = seconds(dt);
        if dt == 0.0 {
            return;
        }
        self.auras.retain_mut(
            |ActiveAura {
                 aura, seconds_left, ..
             }| {
                let Some(remaining) = &mut aura.remaining else {
                    return true;
                };
                *seconds_left -= f64::from(dt);
                *remaining = *seconds_left as f32;
                *remaining > 0.0
            },
        );
    }

    /// Yields the highest-ranked effects up to the strip's display limit.
    pub fn visible(&self) -> impl ExactSizeIterator<Item = AuraProjection<'_, K>> {
        let visible_len = self.auras.len().min(self.visible_limit);
        self.auras[..visible_len]
            .iter()
            .map(|ActiveAura { aura, .. }| AuraProjection {
                aura,
                data_expiring: aura
                    .remaining
                    .is_some_and(|remaining| remaining <= self.expiring_threshold),
            })
    }

    /// Materialize visible `AuraEffect` records when the HUD changes. Publish the result
    /// with [`Self::overflow_count`]. The host supplies localized names and stacks.
    pub fn effects_value<'a>(&self, mut describe: impl FnMut(&K) -> (&'a str, i64)) -> UiValue
    where
        K: Clone + Into<RowKey>,
    {
        UiValue::List(
            self.visible()
                .zip(&self.auras)
                .map(|(projection, entry)| {
                    let aura = projection.aura;
                    let (label, stacks) = describe(&aura.key);
                    UiValue::Object(std::sync::Arc::new(std::collections::BTreeMap::from([
                        ("id".into(), aura.key.clone().into().to_value()),
                        ("label".into(), UiValue::from(label)),
                        (
                            "polarity".into(),
                            UiValue::U64(u64::from(entry.kind != AuraKind::Buff)),
                        ),
                        ("stacks".into(), UiValue::I64(stacks.max(1))),
                        (
                            "remaining_seconds".into(),
                            aura.remaining
                                .map_or(UiValue::Null, |s| UiValue::F64(s.into())),
                        ),
                        ("expiring".into(), UiValue::Bool(projection.data_expiring)),
                    ])))
                })
                .collect(),
        )
    }

    /// Counts active effects omitted from the visible strip.
    pub fn overflow_count(&self) -> usize {
        self.auras.len().saturating_sub(self.visible_limit)
    }
}

impl<K: Ord> AuraStrip<K> {
    /// Refreshes an aura by key. A zero or invalid lifetime removes the timed aura.
    pub fn upsert(&mut self, aura: Aura<K>) {
        self.upsert_effect(aura, AuraKind::Buff);
    }

    /// Refresh a classified effect. A change in dispellability reorders the strip.
    pub fn upsert_effect(&mut self, mut aura: Aura<K>, kind: AuraKind) {
        if let Some(remaining) = &mut aura.remaining {
            *remaining = seconds(*remaining);
            if *remaining == 0.0 {
                self.remove(&aura.key);
                return;
            }
        }
        if let Some(index) = self
            .auras
            .iter()
            .position(|entry| entry.aura.key == aura.key)
        {
            if self.auras[index].kind == kind && self.auras[index].aura.priority == aura.priority {
                self.auras[index].seconds_left = f64::from(aura.remaining.unwrap_or_default());
                self.auras[index].aura.remaining = aura.remaining;
                return;
            }
            self.auras.remove(index);
        }
        let rank = (kind, aura.priority);
        let index = self.auras.partition_point(|entry| {
            let other = (entry.kind, entry.aura.priority);
            other > rank || (other == rank && entry.aura.key < aura.key)
        });
        self.auras.insert(
            index,
            ActiveAura {
                seconds_left: f64::from(aura.remaining.unwrap_or_default()),
                aura,
                kind,
            },
        );
    }

    /// Removes an effect by identity and reports whether it was present.
    pub fn remove(&mut self, key: &K) -> bool {
        let Some(index) = self.auras.iter().position(|entry| &entry.aura.key == key) else {
            return false;
        };
        self.auras.remove(index);
        true
    }
}

/// Nearby world object considered for an interaction prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldInteractCandidate<K> {
    key: K,
    in_range: bool,
}

impl<K> WorldInteractCandidate<K> {
    /// Creates a candidate for an interaction prompt.
    pub const fn new(key: K, in_range: bool) -> Self {
        Self { key, in_range }
    }

    /// Host identity of the possible interaction target.
    pub const fn key(&self) -> &K {
        &self.key
    }

    /// Whether the player can interact with the object now.
    pub const fn in_range(&self) -> bool {
        self.in_range
    }
}

/// Prompt presentation chosen from the number of available targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldInteractStage<'a, K> {
    /// Show a nearby object before interaction is possible.
    Proximity {
        /// First nearby target in host preference order.
        target: &'a K,
    },
    /// Offer immediate interaction with the sole eligible object.
    InRange {
        /// Object that will receive the interaction.
        target: &'a K,
    },
    /// Let the player choose among multiple eligible objects.
    DisambiguationList {
        /// Distinct in-range targets in host preference order.
        candidates: &'a [K],
        /// Zero-based index of the current interaction target.
        selected: usize,
    },
}

/// Projects nearby targets and retains the selection across candidate updates.
#[derive(Debug)]
pub struct WorldInteractPrompt<K> {
    proximity: Option<K>,
    in_range: Vec<K>,
    selected: usize,
}

impl<K> Default for WorldInteractPrompt<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K> WorldInteractPrompt<K> {
    /// Creates a prompt with no nearby or actionable targets.
    pub fn new() -> Self {
        Self {
            proximity: None,
            in_range: Vec::new(),
            selected: 0,
        }
    }

    /// Selects a proximity hint, single target or list, returning `None` for no candidates.
    pub fn project(&self) -> Option<WorldInteractStage<'_, K>> {
        match self.in_range.as_slice() {
            [] => self
                .proximity
                .as_ref()
                .map(|target| WorldInteractStage::Proximity { target }),
            [target] => Some(WorldInteractStage::InRange { target }),
            candidates => Some(WorldInteractStage::DisambiguationList {
                candidates,
                selected: self.selected,
            }),
        }
    }

    /// Enables UI routing alongside gameplay only for a choice between targets.
    pub fn input_route_policy(&self) -> InputRoutePolicy {
        if self.in_range.len() > 1 {
            InputRoutePolicy::GAME_AND_UI
        } else {
            InputRoutePolicy::GAME_ONLY
        }
    }

    /// The target for the host's interact action, when a target is in range.
    pub fn interaction_target(&self) -> Option<&K> {
        self.in_range.get(self.selected)
    }

    /// Consumes signed wheel steps in the disambiguation list. Positive steps advance.
    pub fn scroll(&mut self, steps: i32) -> bool {
        let len = self.in_range.len();
        if len < 2 || steps == 0 {
            return false;
        }
        let offset = steps.unsigned_abs() as usize % len;
        self.selected = if steps > 0 {
            (self.selected + offset) % len
        } else {
            (self.selected + len - offset) % len
        };
        true
    }

    /// Consumes vertical D-pad navigation in the disambiguation list.
    pub fn navigate(&mut self, direction: NavDirection) -> bool {
        match direction {
            NavDirection::Up => self.scroll(-1),
            NavDirection::Down => self.scroll(1),
            _ => false,
        }
    }
}

impl<K: Copy + Eq> WorldInteractPrompt<K> {
    /// Supply nearby candidates in host preference order. The first eligible target is the fallback.
    pub fn set_candidates(
        &mut self,
        candidates: impl IntoIterator<Item = WorldInteractCandidate<K>>,
    ) {
        let previous = self.interaction_target().copied();
        self.in_range.clear();
        self.proximity = None;
        for candidate in candidates {
            if candidate.in_range {
                if !self.in_range.contains(&candidate.key) {
                    self.in_range.push(candidate.key);
                }
            } else {
                self.proximity.get_or_insert(candidate.key);
            }
        }
        self.selected = previous
            .and_then(|key| self.in_range.iter().position(|&candidate| candidate == key))
            .unwrap_or(0);
    }
}

/// Independently bounded notification queues in a combat feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedLane {
    /// Queue for ordinary combat or loot notifications.
    Regular = 0,
    /// Reserved queue for rare drops or other exceptional events.
    HighRarity = 1,
}

/// Coalesced notification with a quantity and remaining display lifetime.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedEntry<K, T> {
    key: K,
    payload: T,
    count: u32,
    remaining: f32,
}

impl<K, T> FeedEntry<K, T> {
    /// Creates a coalesced notification.
    pub const fn new(key: K, payload: T, count: u32, remaining: f32) -> Self {
        Self {
            key,
            payload,
            count,
            remaining,
        }
    }

    /// Identity used to merge repeated notifications in this lane.
    pub const fn key(&self) -> &K {
        &self.key
    }

    /// Most recent host data supplied for this key.
    pub const fn payload(&self) -> &T {
        &self.payload
    }

    /// Saturating sum of quantities merged into this entry.
    pub const fn count(&self) -> u32 {
        self.count
    }

    /// Seconds until expiry.
    pub const fn remaining(&self) -> f32 {
        self.remaining
    }
}

#[derive(Debug)]
struct FeedQueue<K, T> {
    limit: usize,
    entries: VecDeque<FeedEntry<K, T>>,
}

/// Bounded, independently expiring lanes of host-defined notifications.
#[derive(Debug)]
pub struct CombatFeed<K, T> {
    lanes: [FeedQueue<K, T>; 2],
}

/// A coalescing feed for loot quantities and host-provided item metadata.
pub type LootTicker<K, T> = CombatFeed<K, T>;
/// A coalescing feed for kill counts and host-provided event metadata.
pub type KillFeed<K, T> = CombatFeed<K, T>;

impl<K, T> CombatFeed<K, T> {
    /// Allocates independent lane capacities, with zero disabling a lane.
    pub fn new(regular_capacity: usize, high_rarity_capacity: usize) -> Self {
        Self {
            lanes: [regular_capacity, high_rarity_capacity].map(|limit| FeedQueue {
                limit,
                entries: VecDeque::with_capacity(limit),
            }),
        }
    }

    /// Iterates the lane in insertion order, oldest first.
    pub fn entries(
        &self,
        lane: FeedLane,
    ) -> impl DoubleEndedIterator<Item = &FeedEntry<K, T>> + ExactSizeIterator {
        self.lanes[lane as usize].entries.iter()
    }

    /// Keep insertion order within the visible tail, including in-place refreshes.
    pub(crate) fn newest_entries(
        &self,
        lane: FeedLane,
        slots: usize,
    ) -> impl Iterator<Item = &FeedEntry<K, T>> {
        let entries = &self.lanes[lane as usize].entries;
        entries.range(entries.len().saturating_sub(slots)..)
    }

    /// Advances both queues by elapsed seconds and removes expired entries.
    pub fn tick(&mut self, dt: f32) {
        let dt = seconds(dt);
        if dt == 0.0 {
            return;
        }
        for lane in &mut self.lanes {
            lane.entries.retain_mut(|entry| {
                entry.remaining -= dt;
                entry.remaining > 0.0
            });
        }
    }
}

impl<K: Eq, T> CombatFeed<K, T> {
    /// Coalesces by key within the lane, adding to the count and refreshing the payload and lifetime.
    /// Inserting a new key into a full lane evicts its oldest entry.
    pub fn record(
        &mut self,
        lane: FeedLane,
        key: K,
        payload: T,
        count: u32,
        lifetime: f32,
    ) -> bool {
        let lane = &mut self.lanes[lane as usize];
        let remaining = seconds(lifetime);
        if lane.limit == 0 || remaining == 0.0 || count == 0 {
            return false;
        }
        if let Some(entry) = lane.entries.iter_mut().find(|entry| entry.key == key) {
            entry.count = entry.count.saturating_add(count);
            entry.payload = payload;
            entry.remaining = remaining;
        } else {
            if lane.entries.len() == lane.limit {
                lane.entries.pop_front();
            }
            lane.entries.push_back(FeedEntry {
                key,
                payload,
                count,
                remaining,
            });
        }
        true
    }
}

/// Combat result to display as a floating number.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageNumberEvent {
    amount: f32,
    critical: bool,
}

impl DamageNumberEvent {
    /// Creates a damage event with a signed amount.
    pub const fn new(amount: f32, critical: bool) -> Self {
        Self { amount, critical }
    }

    /// Signed quantity supplied for numeric formatting.
    pub const fn amount(&self) -> f32 {
        self.amount
    }

    /// Whether the hit should receive critical-hit emphasis.
    pub const fn critical(&self) -> bool {
        self.critical
    }
}

/// Trajectory and lifetime for a floating combat number.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageNumberMotion {
    duration: f32,
    drift: [f32; 2],
    arc_height: f32,
}

impl DamageNumberMotion {
    /// Creates a trajectory with a lifetime in seconds and displacement in pixels.
    pub const fn new(duration: f32, drift: [f32; 2], arc_height: f32) -> Self {
        Self {
            duration,
            drift,
            arc_height,
        }
    }

    /// Lifetime in seconds.
    pub const fn duration(&self) -> f32 {
        self.duration
    }

    /// Sets the flight duration in seconds.
    #[must_use]
    pub const fn with_duration(mut self, duration: f32) -> Self {
        self.duration = duration;
        self
    }

    /// Final displacement in logical pixels with positive Y down.
    pub const fn drift(&self) -> [f32; 2] {
        self.drift
    }

    /// Peak upward displacement in logical pixels relative to the straight path.
    pub const fn arc_height(&self) -> f32 {
        self.arc_height
    }
}

/// One active damage number with its current displacement and fade.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageNumberProjection {
    event: DamageNumberEvent,
    offset: [f32; 2],
    alpha: f32,
}

impl DamageNumberProjection {
    /// Creates a view of a floating damage number.
    pub const fn new(event: DamageNumberEvent, offset: [f32; 2], alpha: f32) -> Self {
        Self {
            event,
            offset,
            alpha,
        }
    }

    /// Original combat result to format at this position.
    pub const fn event(&self) -> DamageNumberEvent {
        self.event
    }

    /// Paint offset from the skin's anchor in logical pixels with positive Y down.
    pub const fn offset(&self) -> [f32; 2] {
        self.offset
    }

    /// Opacity fades linearly over the event's lifetime.
    pub const fn alpha(&self) -> f32 {
        self.alpha
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveDamageNumber {
    event: DamageNumberEvent,
    motion: DamageNumberMotion,
    anchor: [f32; 2],
    remaining: f32,
    sequence: u64,
}

/// A fixed set of paint slots allocated at creation and reused in place after expiry.
#[derive(Debug)]
pub struct DamageNumberPool {
    slots: Box<[Option<ActiveDamageNumber>]>,
    next_sequence: u64,
}

impl DamageNumberPool {
    /// Allocates a fixed number of reusable damage display slots.
    pub fn new(capacity: usize) -> Self {
        Self {
            slots: vec![None; capacity].into_boxed_slice(),
            next_sequence: 0,
        }
    }

    /// Returns the total number of slots, including idle slots.
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Fills the vacant slot with the lowest index. Returns `None` on invalid input or a full pool.
    pub fn spawn(&mut self, event: DamageNumberEvent, motion: DamageNumberMotion) -> Option<usize> {
        self.spawn_at(event, motion, [0.0, 0.0])
    }

    /// Fills the lowest vacant slot at a screen-space anchor offset relative to the pool root.
    pub fn spawn_at(
        &mut self,
        event: DamageNumberEvent,
        motion: DamageNumberMotion,
        anchor: [f32; 2],
    ) -> Option<usize> {
        self.spawn_inner(event, motion, anchor, false)
    }

    /// Spawns into the lowest vacant slot, or deterministically evicts the oldest active slot.
    pub fn spawn_evicting(
        &mut self,
        event: DamageNumberEvent,
        motion: DamageNumberMotion,
    ) -> Option<usize> {
        self.spawn_at_evicting(event, motion, [0.0, 0.0])
    }

    /// Spawns at `anchor` into a vacant slot, or evicts the oldest active slot when full.
    pub fn spawn_at_evicting(
        &mut self,
        event: DamageNumberEvent,
        motion: DamageNumberMotion,
        anchor: [f32; 2],
    ) -> Option<usize> {
        self.spawn_inner(event, motion, anchor, true)
    }

    fn spawn_inner(
        &mut self,
        event: DamageNumberEvent,
        motion: DamageNumberMotion,
        anchor: [f32; 2],
        evict_oldest: bool,
    ) -> Option<usize> {
        let duration = seconds(motion.duration);
        if self.slots.is_empty()
            || duration == 0.0
            || !event.amount.is_finite()
            || !motion.drift.into_iter().all(f32::is_finite)
            || !anchor.into_iter().all(f32::is_finite)
            || !motion.arc_height.is_finite()
            || motion.arc_height < 0.0
        {
            return None;
        }
        let index = match self.slots.iter().position(Option::is_none) {
            Some(index) => index,
            None if evict_oldest => {
                self.slots
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, slot)| Some((slot.as_ref()?.sequence, idx)))
                    .min_by_key(|&(seq, idx)| (seq, idx))?
                    .1
            }
            None => return None,
        };
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.slots[index] = Some(ActiveDamageNumber {
            event,
            motion: DamageNumberMotion { duration, ..motion },
            anchor,
            remaining: duration,
            sequence,
        });
        Some(index)
    }

    /// Advances lifetimes by elapsed seconds and releases expired slots.
    pub fn tick(&mut self, dt: f32) {
        let dt = seconds(dt);
        if dt == 0.0 {
            return;
        }
        for slot in &mut self.slots {
            if let Some(number) = slot {
                number.remaining -= dt;
                if number.remaining <= 0.0 {
                    *slot = None;
                }
            }
        }
    }

    /// Computes drift, arc and fade for an occupied slot, or `None` if unavailable.
    pub fn project(&self, slot: usize) -> Option<DamageNumberProjection> {
        let number = self.slots.get(slot)?.as_ref()?;
        let alpha = f64::from(number.remaining) / f64::from(number.motion.duration);
        let progress = 1.0 - alpha;
        let arc = f64::from(number.motion.arc_height) * (4.0 * progress * alpha);
        let [x, y] = number.motion.drift.map(f64::from);
        let [ax, ay] = number.anchor.map(f64::from);
        let limit = f64::from(f32::MAX);
        Some(DamageNumberProjection {
            event: number.event,
            offset: [
                (ax + x * progress).clamp(-limit, limit) as f32,
                (ay + y * progress - arc).clamp(-limit, limit) as f32,
            ],
            alpha: alpha as f32,
        })
    }
}

const MAX_DAMAGE_MAGNITUDE: u32 = 1_000_000_000;
pub(crate) const MAX_DAMAGE_GLYPHS: usize = MAX_DAMAGE_MAGNITUDE.ilog10() as usize + 3;

/// Formats a damage number into a caller-supplied stack buffer without heap allocation.
pub fn format_damage_into(buffer: &mut [u8; 23], event: DamageNumberEvent) -> &str {
    let mut len = 0usize;
    let rounded = event.amount.round();
    let negative = rounded.is_sign_negative() && rounded != 0.0;
    let magnitude = rounded.abs().min(MAX_DAMAGE_MAGNITUDE as f32) as u64;
    if negative {
        buffer[len] = b'-';
        len += 1;
    }
    let mut digits = [0u8; 16];
    let mut count = 0usize;
    let mut value = magnitude;
    if value == 0 {
        digits[0] = b'0';
        count = 1;
    } else {
        while value > 0 && count < digits.len() {
            digits[count] = b'0' + (value % 10) as u8;
            value /= 10;
            count += 1;
        }
    }
    while count > 0 && len < buffer.len() {
        count -= 1;
        buffer[len] = digits[count];
        len += 1;
    }
    if event.critical && len < buffer.len() {
        buffer[len] = b'!';
        len += 1;
    }
    std::str::from_utf8(&buffer[..len]).unwrap_or("0")
}
