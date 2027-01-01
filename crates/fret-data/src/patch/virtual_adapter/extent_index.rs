//! Sparse pre-allocated chunked prefix-sum / Fenwick index for measured virtual row extents.
//!
//! Keeps measured row deviations (`measured_size - base_estimate`) in sorted blocks backed by a
//! reusable flat slab, with a Fenwick tree over block totals. After warmup, point updates,
//! prefix queries, offset-to-index lookups, and farthest-entry eviction perform zero heap
//! allocations.

use std::ops::Range;

use crate::ValueKey;

/// Default maximum number of cached measured row extents per virtual window.
///
/// Generously retains measurements across dozens of scrolled viewports (avoiding the
/// 4-window eviction cliff) while remaining bounded in memory (~128-200 KiB worst-case).
pub(crate) const DEFAULT_MEASURED_CAPACITY: usize = 4096;

const BLOCK_CAP: usize = 64;
const SPLIT_AT: usize = BLOCK_CAP / 2;

/// One cached measurement for a logical row.
#[derive(Clone, Debug)]
pub(crate) struct MeasuredEntry {
    pub(crate) row: usize,
    pub(crate) key: ValueKey,
    pub(crate) size: f32,
    pub(crate) delta: f64,
}

impl MeasuredEntry {
    fn empty() -> Self {
        Self {
            row: 0,
            key: ValueKey::U64(0),
            size: 0.0,
            delta: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct BlockMeta {
    slot: u32,
    len: u16,
    min_row: usize,
    max_row: usize,
    sum_delta: f64,
}

/// Two-level chunked sparse prefix-sum index with a Fenwick tree over chunk totals.
#[derive(Clone, Debug, Default)]
pub(crate) struct MeasuredExtentIndex {
    slab: Vec<MeasuredEntry>,
    free_slots: Vec<u32>,
    blocks: Vec<BlockMeta>,
    fenwick: Vec<f64>,
    len: usize,
    #[cfg(test)]
    fenwick_rebuilds: usize,
}

impl MeasuredExtentIndex {
    /// Returns the number of cached measured rows.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub(crate) fn block_count(&self) -> usize {
        self.blocks.len()
    }

    #[cfg(test)]
    pub(crate) fn slab_len(&self) -> usize {
        self.slab.len()
    }

    #[cfg(test)]
    pub(crate) fn memory_bytes(&self) -> usize {
        self.slab.capacity() * std::mem::size_of::<MeasuredEntry>()
            + self.free_slots.capacity() * std::mem::size_of::<u32>()
            + self.blocks.capacity() * std::mem::size_of::<BlockMeta>()
            + self.fenwick.capacity() * std::mem::size_of::<f64>()
    }

    #[cfg(test)]
    pub(crate) fn fenwick_rebuilds(&self) -> usize {
        self.fenwick_rebuilds
    }

    /// Clears all cached measurements while retaining all allocated slab and index capacity.
    pub(crate) fn clear(&mut self) {
        if self.blocks.is_empty() {
            self.len = 0;
            return;
        }
        for block in self.blocks.drain(..) {
            let base = block.slot as usize * BLOCK_CAP;
            for entry in &mut self.slab[base..base + usize::from(block.len)] {
                entry.key = ValueKey::U64(0);
            }
            self.free_slots.push(block.slot);
        }
        self.fenwick.clear();
        self.len = 0;
    }

    /// Looks up a cached measurement by logical row index in `O(log M)`.
    pub(crate) fn get(&self, row: usize) -> Option<&MeasuredEntry> {
        let block_idx = self.blocks.partition_point(|block| block.max_row < row);
        let block = self.blocks.get(block_idx)?;
        if row < block.min_row {
            return None;
        }
        let slice = self.block_slice(*block);
        let pos = slice.binary_search_by_key(&row, |entry| entry.row).ok()?;
        Some(&slice[pos])
    }

    /// Inserts or updates a row's measured size in `O(log M)` and returns the change in delta.
    pub(crate) fn upsert(
        &mut self,
        row: usize,
        key: ValueKey,
        measured: f32,
        base_estimate: f32,
    ) -> f64 {
        let new_delta = f64::from(measured) - f64::from(base_estimate);
        if self.blocks.is_empty() {
            let slot = self.alloc_slot();
            let base = slot as usize * BLOCK_CAP;
            self.slab[base] = MeasuredEntry {
                row,
                key,
                size: measured,
                delta: new_delta,
            };
            self.blocks.push(BlockMeta {
                slot,
                len: 1,
                min_row: row,
                max_row: row,
                sum_delta: new_delta,
            });
            self.len = 1;
            self.fenwick.clear();
            self.fenwick.push(0.0);
            self.fenwick.push(new_delta);
            return new_delta;
        }

        let mut block_idx = self.blocks.partition_point(|block| block.max_row < row);
        if block_idx == self.blocks.len() {
            block_idx -= 1;
        }

        let block = self.blocks[block_idx];
        let base = block.slot as usize * BLOCK_CAP;
        let len = usize::from(block.len);
        match self.slab[base..base + len].binary_search_by_key(&row, |entry| entry.row) {
            Ok(pos) => {
                let entry = &mut self.slab[base + pos];
                let old_delta = entry.delta;
                entry.key = key;
                entry.size = measured;
                entry.delta = new_delta;
                let new_sum = self.recompute_block_sum(block.slot, len);
                let diff = new_sum - self.blocks[block_idx].sum_delta;
                self.blocks[block_idx].sum_delta = new_sum;
                self.fenwick_add(block_idx, diff);
                new_delta - old_delta
            }
            Err(pos) => {
                let entry = MeasuredEntry {
                    row,
                    key,
                    size: measured,
                    delta: new_delta,
                };
                if len < BLOCK_CAP {
                    self.insert_into_block(block_idx, pos, entry);
                } else if pos == BLOCK_CAP
                    && block_idx + 1 < self.blocks.len()
                    && usize::from(self.blocks[block_idx + 1].len) < BLOCK_CAP
                {
                    // Spill to next block when it has spare room to avoid unnecessary splits.
                    self.insert_into_block(block_idx + 1, 0, entry);
                } else if pos == 0
                    && block_idx > 0
                    && usize::from(self.blocks[block_idx - 1].len) < BLOCK_CAP
                {
                    // Spill to preceding block during backward scans when it has spare room.
                    let prev_len = usize::from(self.blocks[block_idx - 1].len);
                    self.insert_into_block(block_idx - 1, prev_len, entry);
                } else {
                    self.split_and_insert(block_idx, pos, entry);
                }
                self.len += 1;
                new_delta
            }
        }
    }

    /// Returns the cumulative deviation for all measured rows strictly before `index` in `O(log M)`.
    pub(crate) fn prefix_delta(&self, index: usize) -> f64 {
        if index == 0 || self.blocks.is_empty() {
            return 0.0;
        }
        let block_idx = self.blocks.partition_point(|block| block.max_row < index);
        let mut sum = self.fenwick_prefix(block_idx);
        if let Some(block) = self.blocks.get(block_idx)
            && block.min_row < index
        {
            for entry in self.block_slice(*block) {
                if entry.row >= index {
                    break;
                }
                sum += entry.delta;
            }
        }
        sum
    }

    /// Finds the first row `idx in 0..count` whose trailing edge exceeds `target_offset` in a
    /// single `O(log M)` pass, returning `(idx, start_offset_of_idx)`.
    ///
    /// Requires a uniform base `estimate > 0.0` (i.e., `offset(r) = estimate * r + prefix_delta(r)`).
    pub(crate) fn index_at_offset(
        &self,
        estimate: f64,
        target_offset: f64,
        count: usize,
    ) -> (usize, f64) {
        if count == 0 || !estimate.is_finite() || estimate <= 0.0 {
            return (0, 0.0);
        }
        if target_offset <= 0.0 {
            return (0, 0.0);
        }
        if self.blocks.is_empty() {
            let idx = ((target_offset / estimate).floor() as usize).min(count);
            return (idx, estimate * idx as f64);
        }

        // Binary lifting over Fenwick tree blocks: find the largest block prefix `bi` such that
        // `offset(blocks[bi - 1].max_row + 1) <= target_offset`.
        let num_blocks = self.blocks.len();
        let mut bi = 0usize;
        let mut acc_delta = 0.0f64;
        let mut bit = 1usize << (usize::BITS - 1 - num_blocks.leading_zeros());
        while bit != 0 {
            let cand = bi + bit;
            if cand <= num_blocks {
                let row_after = self.blocks[cand - 1].max_row.saturating_add(1).min(count);
                let cand_delta = acc_delta + self.fenwick[cand];
                let cand_offset = estimate * row_after as f64 + cand_delta;
                if cand_offset <= target_offset {
                    bi = cand;
                    acc_delta = cand_delta;
                }
            }
            bit >>= 1;
        }

        let mut prev_row = if bi == 0 {
            0
        } else {
            self.blocks[bi - 1].max_row.saturating_add(1).min(count)
        };
        let mut running_delta = acc_delta;

        if let Some(block) = self.blocks.get(bi) {
            for entry in self.block_slice(*block) {
                if entry.row >= count {
                    break;
                }
                if entry.row > prev_row {
                    let gap_end_offset = estimate * entry.row as f64 + running_delta;
                    if target_offset < gap_end_offset {
                        let gap_start_offset = estimate * prev_row as f64 + running_delta;
                        let advance = ((target_offset - gap_start_offset) / estimate)
                            .floor()
                            .max(0.0) as usize;
                        let mut idx = (prev_row + advance).min(entry.row - 1);
                        while idx + 1 < entry.row
                            && estimate * (idx + 1) as f64 + running_delta <= target_offset
                        {
                            idx += 1;
                        }
                        while idx > prev_row
                            && estimate * idx as f64 + running_delta > target_offset
                        {
                            idx -= 1;
                        }
                        return (idx, estimate * idx as f64 + running_delta);
                    }
                }
                let entry_start = estimate * entry.row as f64 + running_delta;
                let entry_end = entry_start + f64::from(entry.size);
                if target_offset < entry_end {
                    return (entry.row, entry_start);
                }
                running_delta += entry.delta;
                prev_row = entry.row + 1;
            }
        }

        if prev_row >= count {
            return (count, estimate * count as f64 + running_delta);
        }
        let tail_start = estimate * prev_row as f64 + running_delta;
        let tail_end = estimate * count as f64 + running_delta;
        if target_offset >= tail_end {
            return (count, tail_end);
        }
        let advance = ((target_offset - tail_start) / estimate).floor().max(0.0) as usize;
        let mut idx = (prev_row + advance).min(count - 1);
        while idx + 1 < count && estimate * (idx + 1) as f64 + running_delta <= target_offset {
            idx += 1;
        }
        while idx > prev_row && estimate * idx as f64 + running_delta > target_offset {
            idx -= 1;
        }
        (idx, estimate * idx as f64 + running_delta)
    }

    /// Recomputes every entry's `delta` against updated base sizes in-place (`0 B` alloc).
    pub(crate) fn recalc_deltas<E>(
        &mut self,
        mut base_size: impl FnMut(usize) -> Result<f32, E>,
    ) -> Result<(), E> {
        for bi in 0..self.blocks.len() {
            let block = self.blocks[bi];
            let base = block.slot as usize * BLOCK_CAP;
            let len = usize::from(block.len);
            let mut sum = 0.0;
            for entry in &mut self.slab[base..base + len] {
                let base_extent = base_size(entry.row)?;
                entry.delta = f64::from(entry.size) - f64::from(base_extent);
                sum += entry.delta;
            }
            self.blocks[bi].sum_delta = sum;
        }
        self.rebuild_fenwick();
        Ok(())
    }

    /// Retains only entries matching `keep`, compacting blocks in-place (`0 B` alloc).
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&MeasuredEntry) -> bool) {
        let mut write_block = 0usize;
        let mut new_len = 0usize;
        for read_block in 0..self.blocks.len() {
            let mut block = self.blocks[read_block];
            let base = block.slot as usize * BLOCK_CAP;
            let old_len = usize::from(block.len);
            let mut write = 0usize;
            let mut sum = 0.0;
            for read in 0..old_len {
                if keep(&self.slab[base + read]) {
                    if write != read {
                        self.slab[base + write] = self.slab[base + read].clone();
                    }
                    sum += self.slab[base + write].delta;
                    write += 1;
                }
            }
            for entry in &mut self.slab[base + write..base + old_len] {
                entry.key = ValueKey::U64(0);
            }
            if write == 0 {
                self.free_slots.push(block.slot);
            } else {
                block.len = write as u16;
                block.min_row = self.slab[base].row;
                block.max_row = self.slab[base + write - 1].row;
                block.sum_delta = sum;
                self.blocks[write_block] = block;
                write_block += 1;
                new_len += write;
            }
        }
        self.blocks.truncate(write_block);
        self.len = new_len;
        self.rebuild_fenwick();
    }

    /// Evicts up to `excess` entries farthest from `center_y`, skipping `visible` and
    /// `is_retained` rows. `base_offset(row)` returns the snapshot's unadjusted prefix offset
    /// at `row`; this index adds its own `prefix_delta(row)`. Operates in-place without freeing
    /// slab capacity (`0 B` alloc) in `O(log M)` amortized time per eviction.
    pub(crate) fn evict_farthest<E>(
        &mut self,
        capacity: usize,
        visible: Range<usize>,
        is_retained: impl Fn(usize) -> bool,
        base_offset: impl Fn(usize) -> Result<f64, E>,
        center_y: f64,
    ) -> Result<usize, E> {
        let excess = self.len.saturating_sub(capacity);
        if excess == 0 || self.blocks.is_empty() {
            return Ok(0);
        }
        let evictable = |row: usize| !visible.contains(&row) && !is_retained(row);
        let mut front_b = 0usize;
        let mut front_p = 0usize;
        let mut back_b = self.blocks.len() - 1;
        let mut back_p = usize::from(self.blocks[back_b].len) - 1;
        let mut removed = 0usize;

        for _ in 0..excess {
            if self.blocks.is_empty() {
                break;
            }
            if !self.advance_front(&mut front_b, &mut front_p, &evictable) {
                break;
            }
            if !self.retreat_back(&mut back_b, &mut back_p, &evictable) {
                break;
            }
            if (front_b, front_p) > (back_b, back_p) {
                break;
            }
            if (front_b, front_p) == (back_b, back_p) {
                let _ = self.remove_entry(front_b, front_p);
                removed += 1;
                break;
            }
            let first = &self.slab[self.blocks[front_b].slot as usize * BLOCK_CAP + front_p];
            let first_row = first.row;
            let first_size = first.size;
            let last = &self.slab[self.blocks[back_b].slot as usize * BLOCK_CAP + back_p];
            let last_row = last.row;
            let last_size = last.size;

            let first_start = base_offset(first_row)? + self.prefix_delta(first_row);
            let last_start = base_offset(last_row)? + self.prefix_delta(last_row);
            let first_dist = (first_start + f64::from(first_size) * 0.5 - center_y).abs();
            let last_dist = (last_start + f64::from(last_size) * 0.5 - center_y).abs();

            if first_dist >= last_dist {
                let block_removed = self.remove_entry(front_b, front_p);
                removed += 1;
                if block_removed {
                    back_b -= 1;
                    front_p = 0;
                } else if back_b == front_b {
                    back_p -= 1;
                }
            } else {
                let block_removed = self.remove_entry(back_b, back_p);
                removed += 1;
                if block_removed {
                    back_b -= 1;
                    back_p = usize::from(self.blocks[back_b].len) - 1;
                } else if back_p > 0 {
                    back_p -= 1;
                } else if back_b > 0 {
                    back_b -= 1;
                    back_p = usize::from(self.blocks[back_b].len) - 1;
                } else {
                    break;
                }
            }
        }
        Ok(removed)
    }

    fn advance_front(
        &self,
        front_b: &mut usize,
        front_p: &mut usize,
        evictable: &impl Fn(usize) -> bool,
    ) -> bool {
        while *front_b < self.blocks.len() {
            let block = self.blocks[*front_b];
            let len = usize::from(block.len);
            if *front_p < len {
                let row = self.slab[block.slot as usize * BLOCK_CAP + *front_p].row;
                if evictable(row) {
                    return true;
                }
                *front_p += 1;
            } else {
                *front_b += 1;
                *front_p = 0;
            }
        }
        false
    }

    fn retreat_back(
        &self,
        back_b: &mut usize,
        back_p: &mut usize,
        evictable: &impl Fn(usize) -> bool,
    ) -> bool {
        loop {
            let block = self.blocks[*back_b];
            let row = self.slab[block.slot as usize * BLOCK_CAP + *back_p].row;
            if evictable(row) {
                return true;
            }
            if *back_p > 0 {
                *back_p -= 1;
            } else if *back_b > 0 {
                *back_b -= 1;
                *back_p = usize::from(self.blocks[*back_b].len) - 1;
            } else {
                return false;
            }
        }
    }

    fn remove_entry(&mut self, block_idx: usize, pos: usize) -> bool {
        let block = self.blocks[block_idx];
        let base = block.slot as usize * BLOCK_CAP;
        let old_len = usize::from(block.len);
        self.len -= 1;
        if old_len == 1 {
            self.slab[base] = MeasuredEntry::empty();
            let is_last = block_idx + 1 == self.blocks.len();
            self.blocks.remove(block_idx);
            self.free_slots.push(block.slot);
            if is_last {
                if self.blocks.is_empty() {
                    self.fenwick.clear();
                } else {
                    self.fenwick.pop();
                }
            } else {
                self.rebuild_fenwick();
            }
            return true;
        }
        for index in pos..old_len - 1 {
            self.slab[base + index] =
                std::mem::replace(&mut self.slab[base + index + 1], MeasuredEntry::empty());
        }
        self.slab[base + old_len - 1] = MeasuredEntry::empty();
        let new_len = old_len - 1;
        let new_sum = self.recompute_block_sum(block.slot, new_len);
        let diff = new_sum - self.blocks[block_idx].sum_delta;
        self.blocks[block_idx].len = new_len as u16;
        self.blocks[block_idx].min_row = self.slab[base].row;
        self.blocks[block_idx].max_row = self.slab[base + new_len - 1].row;
        self.blocks[block_idx].sum_delta = new_sum;
        self.fenwick_add(block_idx, diff);
        false
    }

    /// Iterates all cached measurements in ascending logical row order (double-ended, `0 B` alloc).
    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = &MeasuredEntry> + Clone + '_ {
        self.blocks.iter().flat_map(|block| {
            let base = block.slot as usize * BLOCK_CAP;
            self.slab[base..base + usize::from(block.len)].iter()
        })
    }

    /// Copies entries from `other`, reusing existing slab/index allocations.
    pub(crate) fn clone_from_index(&mut self, other: &Self) {
        self.clear();
        for block in &other.blocks {
            let slot = self.alloc_slot();
            let dst_base = slot as usize * BLOCK_CAP;
            let src_base = block.slot as usize * BLOCK_CAP;
            let len = usize::from(block.len);
            for offset in 0..len {
                self.slab[dst_base + offset] = other.slab[src_base + offset].clone();
            }
            self.blocks.push(BlockMeta { slot, ..*block });
        }
        self.len = other.len;
        self.rebuild_fenwick();
    }

    fn block_slice(&self, block: BlockMeta) -> &[MeasuredEntry] {
        let base = block.slot as usize * BLOCK_CAP;
        &self.slab[base..base + usize::from(block.len)]
    }

    fn alloc_slot(&mut self) -> u32 {
        if let Some(slot) = self.free_slots.pop() {
            return slot;
        }
        let slot = (self.slab.len() / BLOCK_CAP) as u32;
        self.slab
            .resize_with(self.slab.len() + BLOCK_CAP, MeasuredEntry::empty);
        slot
    }

    fn recompute_block_sum(&self, slot: u32, len: usize) -> f64 {
        let base = slot as usize * BLOCK_CAP;
        self.slab[base..base + len]
            .iter()
            .map(|entry| entry.delta)
            .sum()
    }

    fn insert_into_block(&mut self, block_idx: usize, pos: usize, entry: MeasuredEntry) {
        let block = self.blocks[block_idx];
        let base = block.slot as usize * BLOCK_CAP;
        let len = usize::from(block.len);
        for index in (pos..len).rev() {
            self.slab[base + index + 1] =
                std::mem::replace(&mut self.slab[base + index], MeasuredEntry::empty());
        }
        self.slab[base + pos] = entry;
        let new_len = len + 1;
        let new_sum = self.recompute_block_sum(block.slot, new_len);
        let diff = new_sum - self.blocks[block_idx].sum_delta;
        self.blocks[block_idx].len = new_len as u16;
        self.blocks[block_idx].min_row = self.slab[base].row;
        self.blocks[block_idx].max_row = self.slab[base + new_len - 1].row;
        self.blocks[block_idx].sum_delta = new_sum;
        self.fenwick_add(block_idx, diff);
    }

    fn split_and_insert(&mut self, block_idx: usize, pos: usize, entry: MeasuredEntry) {
        if pos == BLOCK_CAP {
            // Sequential forward append: keep the full left block packed at 100% density and
            // start a fresh right block with the new entry.
            let right_slot = self.alloc_slot();
            let right_base = right_slot as usize * BLOCK_CAP;
            let row = entry.row;
            let delta = entry.delta;
            self.slab[right_base] = entry;
            let meta = BlockMeta {
                slot: right_slot,
                len: 1,
                min_row: row,
                max_row: row,
                sum_delta: delta,
            };
            if block_idx + 1 == self.blocks.len() {
                self.blocks.push(meta);
                self.fenwick_push(delta);
            } else {
                self.blocks.insert(block_idx + 1, meta);
                self.rebuild_fenwick();
            }
            return;
        }
        if pos == 0 {
            // Sequential backward prepend: keep the full right block packed at 100% density and
            // start a fresh left block with the new entry.
            let left_slot = self.alloc_slot();
            let left_base = left_slot as usize * BLOCK_CAP;
            let row = entry.row;
            let delta = entry.delta;
            self.slab[left_base] = entry;
            self.blocks.insert(
                block_idx,
                BlockMeta {
                    slot: left_slot,
                    len: 1,
                    min_row: row,
                    max_row: row,
                    sum_delta: delta,
                },
            );
            self.rebuild_fenwick();
            return;
        }
        let right_slot = self.alloc_slot();
        let left_slot = self.blocks[block_idx].slot;
        let left_base = left_slot as usize * BLOCK_CAP;
        let right_base = right_slot as usize * BLOCK_CAP;
        let right_len = BLOCK_CAP - SPLIT_AT;
        for offset in 0..right_len {
            self.slab[right_base + offset] = std::mem::replace(
                &mut self.slab[left_base + SPLIT_AT + offset],
                MeasuredEntry::empty(),
            );
        }
        let left_sum = self.recompute_block_sum(left_slot, SPLIT_AT);
        let right_sum = self.recompute_block_sum(right_slot, right_len);
        self.blocks[block_idx] = BlockMeta {
            slot: left_slot,
            len: SPLIT_AT as u16,
            min_row: self.slab[left_base].row,
            max_row: self.slab[left_base + SPLIT_AT - 1].row,
            sum_delta: left_sum,
        };
        self.blocks.insert(
            block_idx + 1,
            BlockMeta {
                slot: right_slot,
                len: right_len as u16,
                min_row: self.slab[right_base].row,
                max_row: self.slab[right_base + right_len - 1].row,
                sum_delta: right_sum,
            },
        );
        self.rebuild_fenwick();
        if pos <= SPLIT_AT {
            self.insert_into_block(block_idx, pos, entry);
        } else {
            self.insert_into_block(block_idx + 1, pos - SPLIT_AT, entry);
        }
    }

    fn fenwick_push(&mut self, delta: f64) {
        let n = self.blocks.len();
        if self.fenwick.is_empty() {
            self.fenwick.push(0.0);
        }
        let lowbit = n.isolate_lowest_one();
        let value = (self.fenwick_prefix(n - 1) - self.fenwick_prefix(n - lowbit)) + delta;
        self.fenwick.push(value);
    }

    fn rebuild_fenwick(&mut self) {
        #[cfg(test)]
        {
            self.fenwick_rebuilds += 1;
        }
        let n = self.blocks.len();
        self.fenwick.clear();
        self.fenwick.resize(n + 1, 0.0);
        for (index, block) in self.blocks.iter().enumerate() {
            // Earlier children have already contributed their full subtrees.
            let i = index + 1;
            self.fenwick[i] += block.sum_delta;
            let parent = i + i.isolate_lowest_one();
            if parent <= n {
                self.fenwick[parent] += self.fenwick[i];
            }
        }
    }

    fn fenwick_add(&mut self, block_idx: usize, diff: f64) {
        let n = self.blocks.len();
        let mut i = block_idx + 1;
        while i <= n {
            self.fenwick[i] += diff;
            i += i.isolate_lowest_one();
        }
    }

    fn fenwick_prefix(&self, block_count: usize) -> f64 {
        let mut sum = 0.0;
        let mut i = block_count.min(self.blocks.len());
        while i > 0 {
            sum += self.fenwick[i];
            i &= i - 1;
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_delta_and_index_at_offset_match_brute_force_across_splits() {
        let mut index = MeasuredExtentIndex::default();
        let estimate = 32.0_f32;
        let count = 2000usize;
        let mut expected = vec![estimate; count];

        // Insert out-of-order across multiple block splits (more than 4 * BLOCK_CAP entries).
        for step in 0..320usize {
            let row = (step * 73 + 17) % count;
            let measured = match step % 4 {
                0 => 20.0,
                1 => 64.0,
                2 => 96.0,
                _ => 48.5,
            };
            expected[row] = measured;
            index.upsert(row, ValueKey::U64(row as u64), measured, estimate);
        }
        // Update existing entries as well.
        for row in [0usize, 17, 199, 512, 1999] {
            expected[row] = 112.0;
            index.upsert(row, ValueKey::U64(row as u64), 112.0, estimate);
        }

        let mut offsets = Vec::with_capacity(count + 1);
        offsets.push(0.0_f64);
        for &size in &expected {
            offsets.push(*offsets.last().unwrap() + f64::from(size));
        }

        for (row, &expected_offset) in offsets.iter().enumerate() {
            let got = f64::from(estimate) * row as f64 + index.prefix_delta(row);
            assert!(
                (got - expected_offset).abs() < 1e-6,
                "row {row}: got {got}, expected {expected_offset}"
            );
        }

        for row in 0..count {
            let start = offsets[row];
            let mid = start + f64::from(expected[row]) * 0.5;
            for probe in [start, mid] {
                let (found, found_start) = index.index_at_offset(f64::from(estimate), probe, count);
                assert_eq!(found, row, "probe {probe} (start={start})");
                assert!((found_start - start).abs() < 1e-6);
            }
        }
        let total = *offsets.last().unwrap();
        assert_eq!(
            index.index_at_offset(f64::from(estimate), total + 10.0, count),
            (count, total)
        );
    }

    #[test]
    fn rebuilt_prefixes_match_naive_sums_after_random_updates_and_evictions() {
        let mut index = MeasuredExtentIndex::default();
        let mut expected = vec![0.0; 4096];
        let mut seed = 17_u32;
        for round in 0..12 {
            for _ in 0..1200 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let row = (seed >> 20) as usize;
                let size = 8.0 + (seed % 128) as f32 * 0.5;
                expected[row] = f64::from(size - 32.0);
                index.upsert(row, ValueKey::U64(row as u64), size, 32.0);
            }
            let center = round * 317;
            index
                .evict_farthest::<()>(
                    700,
                    center..center + 1,
                    |_| false,
                    |row| Ok(row as f64 * 32.0),
                    center as f64 * 32.0,
                )
                .unwrap();
            assert_eq!(index.len(), 700);
            index.rebuild_fenwick();
            let mut sum = 0.0;
            for (row, delta) in expected.iter_mut().enumerate() {
                if index.get(row).is_none() {
                    *delta = 0.0;
                }
                sum += *delta;
                assert_eq!(index.prefix_delta(row + 1), sum);
            }
        }
    }

    #[test]
    fn full_capacity_4096_continuous_scroll_stays_packed_amortized_and_zero_alloc() {
        let mut index = MeasuredExtentIndex::default();
        let estimate = 32.0_f32;
        let capacity = DEFAULT_MEASURED_CAPACITY;

        // Fill 4096 sequential entries (100% dense packing: 64 blocks = 4096 slab slots).
        for row in 0..capacity {
            let measured = if row % 2 == 0 { 48.0 } else { 80.0 };
            index.upsert(row, ValueKey::U64(row as u64), measured, estimate);
        }
        assert_eq!(index.len(), capacity);
        assert_eq!(index.block_count(), capacity / BLOCK_CAP);
        assert_eq!(index.slab_len(), capacity);
        // Sequential forward fill must perform 0 full Fenwick rebuilds and stay within ~256 KiB.
        assert_eq!(index.fenwick_rebuilds(), 0);
        assert!(
            index.memory_bytes() <= 280 * 1024,
            "4096 sequential entries exceeded memory budget: {} bytes (entry={}B)",
            index.memory_bytes(),
            std::mem::size_of::<MeasuredEntry>()
        );

        // Warm up one extra block cycle so the rolling slab slot pool reaches steady state.
        for row in capacity..capacity + BLOCK_CAP * 2 {
            let measured = if row % 3 == 0 { 96.0 } else { 40.0 };
            index.upsert(row, ValueKey::U64(row as u64), measured, estimate);
            index
                .evict_farthest::<()>(
                    capacity,
                    row..row + 1,
                    |_| false,
                    |r| Ok(f64::from(estimate) * r as f64),
                    f64::from(estimate) * row as f64,
                )
                .unwrap();
        }
        assert_eq!(index.len(), capacity);

        // Steady-state scroll at full capacity 4096: 0 B allocations and at most 1 Fenwick
        // rebuild per BLOCK_CAP (64) evictions (proving localized O(log M) eviction).
        let rebuilds_before = index.fenwick_rebuilds();
        let steps = 512usize;
        let alloc = allocation_counter::measure(|| {
            for step in 0..steps {
                let row = capacity + BLOCK_CAP * 2 + step;
                let measured = if row.is_multiple_of(3) { 96.0 } else { 40.0 };
                index.upsert(row, ValueKey::U64(row as u64), measured, estimate);
                let evicted = index
                    .evict_farthest::<()>(
                        capacity,
                        row..row + 1,
                        |_| false,
                        |r| Ok(f64::from(estimate) * r as f64),
                        f64::from(estimate) * row as f64,
                    )
                    .unwrap();
                assert_eq!(evicted, 1);
                let target = f64::from(estimate) * row as f64 + index.prefix_delta(row) + 5.0;
                let (found, _) = index.index_at_offset(f64::from(estimate), target, 100_000);
                assert_eq!(found, row);
            }
        });
        assert_eq!(alloc.bytes_total, 0, "{alloc:?}");
        let rebuilds_during = index.fenwick_rebuilds() - rebuilds_before;
        assert!(
            rebuilds_during <= steps / BLOCK_CAP + 2,
            "expected amortized <= {} Fenwick rebuilds over {steps} evictions, got {rebuilds_during}",
            steps / BLOCK_CAP + 2
        );
        assert_eq!(index.len(), capacity);
    }

    #[test]
    fn capacities_zero_and_one_honor_active_vs_offscreen_eviction() {
        let mut index = MeasuredExtentIndex::default();
        let estimate = 28.0_f32;
        for row in 0..10usize {
            index.upsert(row, ValueKey::U64(row as u64), 44.0, estimate);
        }
        // Capacity 0: evict all offscreen entries, keep only visible/retained active rows (4..6).
        let evicted = index
            .evict_farthest::<()>(
                0,
                4..6,
                |_| false,
                |r| Ok(f64::from(estimate) * r as f64),
                5.0 * f64::from(estimate),
            )
            .unwrap();
        assert_eq!(evicted, 8);
        assert_eq!(index.len(), 2);
        assert!(index.get(4).is_some() && index.get(5).is_some());
        assert!(index.get(0).is_none() && index.get(9).is_none());

        // Capacity 1 with 1 visible row (4..5): row 5 becomes offscreen and is evicted immediately.
        let evicted = index
            .evict_farthest::<()>(
                1,
                4..5,
                |_| false,
                |r| Ok(f64::from(estimate) * r as f64),
                4.0 * f64::from(estimate),
            )
            .unwrap();
        assert_eq!(evicted, 1);
        assert_eq!(index.len(), 1);
        assert!(index.get(4).is_some());

        // Capacity 1 with empty visible range: keeps the single closest entry.
        index.upsert(1, ValueKey::U64(1), 44.0, estimate);
        let evicted = index
            .evict_farthest::<()>(
                1,
                0..0,
                |_| false,
                |r| Ok(f64::from(estimate) * r as f64),
                4.0 * f64::from(estimate),
            )
            .unwrap();
        assert_eq!(evicted, 1);
        assert_eq!(index.len(), 1);
        assert!(index.get(4).is_some());
    }
}
