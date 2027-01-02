use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use taffy::tree::{Baselines, CollapsibleMarginSet, ScrollableOverflow};
use taffy::{AvailableSpace, LayoutInput, LayoutOutput, RequestedAxis, RunMode, Size};

pub(super) const NO_SLOT: u32 = u32::MAX;
const CACHE_SLOTS: usize = 9;

#[derive(Debug)]
enum Slot<T> {
    Used(T),
    Free(u32),
}

/// Indices belong to the retained node or to the arena that manages their references.
#[derive(Debug)]
pub(super) struct Pool<T> {
    slots: Vec<Slot<T>>,
    free: u32,
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: NO_SLOT,
        }
    }
}

impl<T> Pool<T> {
    pub(super) fn insert(&mut self, value: T) -> u32 {
        if self.free == NO_SLOT {
            assert!(self.slots.len() < 1 << 31, "layout pool exhausted");
            let id = self.slots.len() as u32;
            self.slots.push(Slot::Used(value));
            id
        } else {
            let id = self.free;
            let slot = &mut self.slots[id as usize];
            let Slot::Free(next) = std::mem::replace(slot, Slot::Used(value)) else {
                unreachable!("layout pool free list");
            };
            self.free = next;
            id
        }
    }

    pub(super) fn get(&self, id: u32) -> Option<&T> {
        match self.slots.get(id as usize)? {
            Slot::Used(value) => Some(value),
            Slot::Free(_) => None,
        }
    }

    pub(super) fn get_mut(&mut self, id: u32) -> &mut T {
        match &mut self.slots[id as usize] {
            Slot::Used(value) => value,
            Slot::Free(_) => unreachable!("live layout pool index"),
        }
    }

    pub(super) fn remove(&mut self, id: u32) -> T {
        let slot = &mut self.slots[id as usize];
        let Slot::Used(value) = std::mem::replace(slot, Slot::Free(self.free)) else {
            unreachable!("live layout pool index");
        };
        self.free = id;
        value
    }
}

pub(super) fn normalize_available(mut input: LayoutInput) -> LayoutInput {
    input.available_space = input
        .known_dimensions
        .zip_map(input.available_space, |known, space| {
            known.map_or(space, AvailableSpace::Definite)
        });
    input.known_dimensions_are_definite = input
        .known_dimensions_are_definite
        .zip_map(input.known_dimensions, |definite, known| {
            definite || known.is_none()
        });
    input
}

#[derive(Debug, PartialEq)]
struct CachedOutput {
    size: Size<f32>,
    overflow: ScrollableOverflow,
    baselines: Baselines,
}

impl CachedOutput {
    fn new(input: LayoutInput, output: &LayoutOutput) -> Option<Self> {
        // Nonempty out-of-flow lists belong to the current traversal. Fret's supported
        // formatting contexts have no collapsing margins.
        if !output.oof_candidates.is_empty()
            || output.margins_can_collapse_through
            || output.top_margin != CollapsibleMarginSet::ZERO
            || output.bottom_margin != CollapsibleMarginSet::ZERO
        {
            return None;
        }
        Some(if input.run_mode == RunMode::ComputeSize {
            Self {
                size: output.size,
                overflow: ScrollableOverflow::ZERO,
                baselines: Baselines::NONE,
            }
        } else {
            Self {
                size: output.size,
                overflow: output.scrollable_overflow_rect,
                baselines: output.baselines,
            }
        })
    }

    fn layout(&self) -> LayoutOutput {
        // The node already handled its own positioning area before storing this result.
        LayoutOutput::from_sizes_and_baselines(self.size, self.overflow, self.baselines)
    }
}

// The compact box pool stores only size and overflow. Reject every final
// that needs a baseline, collapsing margin or traversal-owned OOF data.
pub(super) fn compact_box_output(input: LayoutInput, output: &LayoutOutput) -> bool {
    CachedOutput::new(input, output).is_some_and(|cached| cached.baselines == Baselines::NONE)
}

/// Independent axes and cell track choices are inputs to descendant layout,
/// even when the solver's numeric constraints happen to be identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct SupplyKey(u8);

impl SupplyKey {
    /// Encode the two axis proofs and the three possible single-cell tracks.
    pub(super) fn new(axes: [bool; 2], cell: Option<[&[super::TrackSize]; 2]>) -> Self {
        let track = |tracks: &[super::TrackSize]| {
            if tracks == crate::runtime::AUTO_TRACK_SLICE {
                1
            } else if tracks == crate::runtime::CLAMPED_FIT_TRACK_SLICE {
                2
            } else {
                3
            }
        };
        let tracks = cell.map_or(0, |[x, y]| track(x) << 2 | track(y) << 4);
        Self(u8::from(axes[0]) | u8::from(axes[1]) << 1 | tracks)
    }
}

#[derive(Debug)]
pub(super) struct LayoutCache {
    supply: SupplyKey,
    input: LayoutInput,
    output: CachedOutput,
    next: u32,
    used: AtomicBool,
}

impl LayoutCache {
    fn is_final(&self) -> bool {
        self.input.run_mode == RunMode::PerformLayout
    }

    fn matches(&self, mut input: LayoutInput) -> bool {
        if self.is_final() {
            return self.input == input;
        }
        if self.input.axis == RequestedAxis::Both {
            input.axis = RequestedAxis::Both;
        }
        self.input == input
    }
}

impl Pool<LayoutCache> {
    pub(super) fn clear(&mut self, head: &mut u32) {
        while *head != NO_SLOT {
            *head = self.remove(*head).next;
        }
    }

    pub(super) fn find(
        &self,
        mut head: u32,
        input: LayoutInput,
        supply: SupplyKey,
    ) -> Option<LayoutOutput> {
        let first = head;
        while let Some(entry) = self.get(head) {
            if entry.supply == supply && entry.matches(input) {
                if entry.is_final() && !entry.used.load(Relaxed) {
                    let mut other = first;
                    while let Some(slot) = self.get(other) {
                        if slot.is_final() {
                            slot.used.store(false, Relaxed);
                        }
                        other = slot.next;
                    }
                }
                entry.used.store(true, Relaxed);
                return Some(entry.output.layout());
            }
            head = entry.next;
        }
        None
    }

    pub(super) fn first_baseline(&self, mut head: u32) -> Option<f32> {
        while let Some(entry) = self.get(head) {
            if entry.is_final() && entry.used.load(Relaxed) {
                return entry.output.baselines.first;
            }
            head = entry.next;
        }
        None
    }

    // Only the two retained leaf finals can prove a transition, including a
    // cache hit on a resize reversal. Reject missing or evicted measurements.
    pub(super) fn same_text_baseline(&self, mut head: u32, widths: [f32; 2], height: f32) -> bool {
        let mut lines = [None; 2];
        while let Some(entry) = self.get(head) {
            let size = entry.output.size;
            if entry.is_final() && size.height == height {
                for (index, width) in widths.iter().enumerate() {
                    if size.width == *width {
                        lines[index] = entry.output.baselines.first.map(f32::to_bits);
                    }
                }
            }
            head = entry.next;
        }
        lines[0].is_some() && lines[0] == lines[1]
    }

    #[cfg(test)]
    pub(super) fn final_baseline(&self, head: u32) -> Option<u32> {
        self.first_baseline(head).map(f32::to_bits)
    }

    #[cfg(test)]
    pub(super) fn shift_final_baseline(
        &mut self,
        mut head: u32,
        width: f32,
        height: f32,
        delta: f32,
    ) -> bool {
        while head != NO_SLOT {
            let entry = self.get_mut(head);
            if entry.is_final()
                && entry.output.size.height == height
                && entry.output.size.width == width
            {
                entry.output.baselines.first = entry.output.baselines.first.map(|b| b + delta);
                return true;
            }
            head = entry.next;
        }
        false
    }

    // A row plan belongs to the sole published container final. Size probes
    // never authorize placement, and a new final still replaces this one in store.
    pub(super) fn row_final(
        &self,
        mut head: u32,
        mut input: LayoutInput,
        supply: SupplyKey,
        auto_height: bool,
    ) -> bool {
        while let Some(entry) = self.get(head) {
            if entry.is_final() {
                if auto_height {
                    input.known_dimensions.height = entry.input.known_dimensions.height;
                    input.available_space.height = entry.input.available_space.height;
                }
                input.known_dimensions.width = entry.input.known_dimensions.width;
                input.parent_size.width = entry.input.parent_size.width;
                input.available_space.width = entry.input.available_space.width;
                return entry.input == input && entry.supply == supply;
            }
            head = entry.next;
        }
        false
    }

    // Finals stay in list order when size probes rotate. On a miss the first
    // final is replaced unless it was most recently used, in which case we
    // append or replace the second. Reuse the same clock for measured ink.
    pub(super) fn next_final_slot(&self, mut head: u32) -> usize {
        while let Some(entry) = self.get(head) {
            if entry.is_final() {
                return usize::from(entry.used.load(Relaxed));
            }
            head = entry.next;
        }
        0
    }

    /// Returns whether a probe was discarded. A dirty leaf can only validate its
    /// ancestors' cached results when it can replay every contributing probe.
    pub(super) fn store(
        &mut self,
        head: &mut u32,
        input: LayoutInput,
        output: &LayoutOutput,
        can_replay_final: bool,
        supply: SupplyKey,
    ) -> bool {
        let Some(output) = CachedOutput::new(input, output) else {
            if input.run_mode == RunMode::PerformLayout {
                self.clear(head);
            }
            return true;
        };
        let mut entry = LayoutCache {
            supply,
            input,
            output,
            next: NO_SLOT,
            used: AtomicBool::new(true),
        };
        let mut ids = [NO_SLOT; CACHE_SLOTS];
        let (mut id, mut len) = (*head, 0);
        // Containers publish descendant positions and reveals publish natural boxes.
        // Only a leaf without either side effect can replay an older final.
        let mut finals = 0;
        let mut oldest = NO_SLOT;
        while let Some(previous) = self.get(id) {
            if previous.is_final() && entry.is_final() {
                finals += 1;
                if oldest == NO_SLOT || !previous.used.load(Relaxed) {
                    oldest = id;
                }
            }
            if previous.input == input && previous.supply == supply
                || !can_replay_final && previous.is_final() && entry.is_final()
            {
                let discarded = previous.input != input;
                entry.next = previous.next;
                *self.get_mut(id) = entry;
                return discarded;
            }
            ids[len] = id;
            len += 1;
            id = previous.next;
        }
        if can_replay_final && entry.is_final() {
            for &slot in &ids[..len] {
                let other = self.get_mut(slot);
                if other.is_final() {
                    other.used.store(false, Relaxed);
                }
            }
            if finals == 2 {
                entry.next = self.get_mut(oldest).next;
                *self.get_mut(oldest) = entry;
                return true;
            }
        }
        if len == 0 {
            *head = self.insert(entry);
            return false;
        }
        let tail = ids[len - 1];
        if len < CACHE_SLOTS {
            let new = self.insert(entry);
            self.get_mut(tail).next = new;
            return false;
        }

        // Walk the clock from the front. A used size probe gets a second chance,
        // and final layout entries stay pinned.
        let mut sizes = ids.into_iter().enumerate().filter_map(|(index, id)| {
            let probe = self.get(id).filter(|probe| !probe.is_final())?;
            Some((index, id, probe))
        });
        let Some(first) = sizes.clone().next() else {
            unreachable!("at most two of nine slots are finals");
        };
        let (index, victim, probe) = sizes
            .find(|(_, _, probe)| !probe.used.swap(false, Relaxed))
            .unwrap_or(first);
        if victim != tail {
            let next = probe.next;
            if index == 0 {
                *head = next;
            } else {
                self.get_mut(ids[index - 1]).next = next;
            }
            self.get_mut(tail).next = victim;
        }
        *self.get_mut(victim) = entry;
        true
    }

    pub(super) fn measures_as_before(
        &self,
        mut head: u32,
        mut measure: impl FnMut(LayoutInput) -> LayoutOutput,
    ) -> bool {
        let mut final_layout = false;
        while let Some(entry) = self.get(head) {
            let output = measure(entry.input);
            if CachedOutput::new(entry.input, &output).as_ref() != Some(&entry.output) {
                return false;
            }
            final_layout |= entry.is_final();
            head = entry.next;
        }
        final_layout
    }
}
