use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher, Hash};

use fret_render::{
    IconId, Rect,
    raster::{GlyphVariant, RasterContent, RasterImage},
};

use crate::{
    abi::{FRET_ERR_CAPACITY, FRET_ERR_INVALID_ARGUMENT, FretResult},
    arena::{Allocator, Buffer},
};

use super::types::*;

pub(super) const PAGE_SIDE: u32 = 1024;
pub(super) const TILE_LIMIT: u32 = PAGE_SIDE - 2;
const ROW_ALIGNMENT: u32 = 256;
const PLACEMENT_ALIGNMENT: u32 = 512;
const MAX_ATLAS_PAGES: u32 = 16;
const INITIAL_CACHE_SLOTS: usize = 256;
const MAX_NEGATIVE_CACHE_ENTRIES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum RasterKey {
    Glyph(GlyphVariant, bool),
    Icon(IconId, [u32; 2]),
}

#[derive(Clone, Copy)]
pub(super) struct Tile {
    pub page: u32,
    pub uv: [f32; 4],
    pub bounds: Rect,
    pub color: bool,
}

#[derive(Clone, Copy)]
struct Shelf {
    page: u32,
    origin_y: u32,
    width: u32,
    height: u32,
    dirty_x: u32,
    dirty_height: u32,
    op_index: u32,
    dirty: bool,
    color: bool,
    private: bool,
}

#[derive(Clone, Copy)]
struct TileCopy {
    shelf: usize,
    x: u32,
    width: u32,
    height: u32,
    source: usize,
}

#[derive(Clone, Copy)]
struct CacheSlot {
    hash: u64,
    key: Option<RasterKey>,
    tile: Option<Tile>,
}

impl CacheSlot {
    const EMPTY: Self = Self {
        hash: 0,
        key: None,
        tile: None,
    };
}

pub(super) struct Atlas {
    pub ops: Buffer<FretAtlasOp>,
    pub staging: Buffer<u8>,
    pixels: Buffer<u8>,
    shelves: Buffer<Shelf>,
    dirty_shelves: Buffer<usize>,
    tiles: Buffer<TileCopy>,
    // Open shelves for the four format/privacy combinations.
    open: [Option<usize>; 4],
    pages: u32,
    reset_pending: bool,
    overflowed: bool,
    mutated_this_frame: bool,
    cache: Buffer<CacheSlot>,
    cache_len: usize,
    negative_entries: usize,
    allocator: Allocator,
}

impl Atlas {
    pub fn new(allocator: Allocator) -> Self {
        Self {
            ops: Buffer::new(allocator),
            staging: Buffer::new(allocator),
            pixels: Buffer::new(allocator),
            shelves: Buffer::new(allocator),
            dirty_shelves: Buffer::new(allocator),
            tiles: Buffer::new(allocator),
            open: [None; 4],
            pages: 0,
            reset_pending: false,
            overflowed: false,
            mutated_this_frame: false,
            cache: Buffer::new(allocator),
            cache_len: 0,
            negative_entries: 0,
            allocator,
        }
    }

    /// Clears only per-frame upload staging while retaining cached tiles and shelf layout.
    pub fn begin_frame(&mut self) {
        self.ops.clear();
        self.staging.clear();
        self.pixels.clear();
        self.tiles.clear();
        self.dirty_shelves.clear();
        self.overflowed = false;
        self.mutated_this_frame = false;
    }

    /// Drops all cached glyphs/icons and pages, marking the next upload batch with `FRET_ATLAS_RESET`.
    pub fn reset(&mut self) {
        let had_content = self.pages > 0 || self.cache_len > 0 || self.mutated_this_frame;
        self.ops.clear();
        self.staging.clear();
        self.pixels.clear();
        self.shelves.clear();
        self.dirty_shelves.clear();
        self.tiles.clear();
        self.open.fill(None);
        self.pages = 0;
        self.overflowed = false;
        self.mutated_this_frame = false;
        self.cache_len = 0;
        self.negative_entries = 0;
        for slot in &mut *self.cache {
            slot.key = None;
        }
        if had_content {
            self.reset_pending = true;
        }
    }

    pub fn has_entries(&self) -> bool {
        self.pages > 0 || self.cache_len > 0
    }

    pub fn was_mutated_this_frame(&self) -> bool {
        self.mutated_this_frame || !self.dirty_shelves.is_empty()
    }

    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    fn hash_key(key: RasterKey) -> u64 {
        BuildHasherDefault::<DefaultHasher>::default().hash_one(key)
    }

    pub fn lookup(&self, key: RasterKey) -> Option<Option<Tile>> {
        let len = self.cache.len();
        if len == 0 {
            return None;
        }
        let hash = Self::hash_key(key);
        let mask = len - 1;
        let mut index = (hash as usize) & mask;
        loop {
            let slot = self.cache[index];
            let slot_key = slot.key?;
            if slot.hash == hash && slot_key == key {
                return Some(slot.tile);
            }
            index = (index + 1) & mask;
        }
    }

    fn grow_cache(&mut self) -> FretResult<()> {
        let new_len = if self.cache.is_empty() {
            INITIAL_CACHE_SLOTS
        } else {
            self.cache.len().checked_mul(2).ok_or(FRET_ERR_CAPACITY)?
        };
        let mut next = Buffer::new(self.allocator);
        next.resize(new_len, CacheSlot::EMPTY)?;
        let mask = new_len - 1;
        for slot in &*self.cache {
            if slot.key.is_none() {
                continue;
            }
            let mut index = (slot.hash as usize) & mask;
            while next[index].key.is_some() {
                index = (index + 1) & mask;
            }
            next[index] = *slot;
        }
        self.cache = next;
        Ok(())
    }

    pub fn remember(&mut self, key: RasterKey, tile: Option<Tile>) -> FretResult<()> {
        if tile.is_none() && self.negative_entries >= MAX_NEGATIVE_CACHE_ENTRIES {
            return Ok(());
        }
        self.mutated_this_frame = true;
        if self.cache.is_empty() || (self.cache_len + 1) * 10 >= self.cache.len() * 7 {
            self.grow_cache()?;
        }
        let hash = Self::hash_key(key);
        let mask = self.cache.len() - 1;
        let mut index = (hash as usize) & mask;
        loop {
            let slot = &mut self.cache[index];
            let Some(slot_key) = slot.key else {
                *slot = CacheSlot {
                    hash,
                    key: Some(key),
                    tile,
                };
                self.cache_len += 1;
                if tile.is_none() {
                    self.negative_entries += 1;
                }
                return Ok(());
            };
            if slot.hash == hash && slot_key == key {
                if slot.tile.is_none() && tile.is_some() {
                    self.negative_entries = self.negative_entries.saturating_sub(1);
                } else if slot.tile.is_some() && tile.is_none() {
                    self.negative_entries += 1;
                }
                slot.tile = tile;
                return Ok(());
            }
            index = (index + 1) & mask;
        }
    }

    pub fn insert(&mut self, image: &RasterImage, bounds: Rect, private: bool) -> FretResult<Tile> {
        let width = image.placement().width;
        let height = image.placement().height;
        let color = image.content() == RasterContent::Color;
        let bytes_per_pixel = if color { 4 } else { 1 };
        if width == 0
            || height == 0
            || width > TILE_LIMIT
            || height > TILE_LIMIT
            || image.data().len() != (width * height * bytes_per_pixel) as usize
        {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }

        self.mutated_this_frame = true;
        let shelf = self.shelf(width + 2, height + 2, color, private)?;
        let was_dirty = self.shelves[shelf].dirty;
        if !was_dirty {
            self.dirty_shelves.push(shelf)?;
            let record = &mut self.shelves[shelf];
            record.dirty = true;
            record.dirty_x = record.width;
            record.dirty_height = 0;
        }
        let record = &mut self.shelves[shelf];
        let x = record.width;
        record.width += width + 2;
        record.height = record.height.max(height + 2);
        record.dirty_height = record.dirty_height.max(height + 2);
        let tile = Tile {
            page: record.page,
            uv: [
                x + 1,
                record.origin_y + 1,
                x + 1 + width,
                record.origin_y + 1 + height,
            ]
            .map(|value| value as f32 / PAGE_SIDE as f32),
            bounds,
            color,
        };
        let source = self.pixels.len();
        self.pixels.extend_from_slice(image.data())?;
        self.tiles.push(TileCopy {
            shelf,
            x,
            width,
            height,
            source,
        })?;
        Ok(tile)
    }

    fn shelf(&mut self, width: u32, height: u32, color: bool, private: bool) -> FretResult<usize> {
        let class = usize::from(color) + 2 * usize::from(private);
        let mut page_and_y = None;
        if let Some(index) = self.open[class] {
            let current = self.shelves[index];
            if current.width + width <= PAGE_SIDE && current.origin_y + height <= PAGE_SIDE {
                return Ok(index);
            }
            let next_y = current.origin_y + current.height;
            if next_y + height <= PAGE_SIDE {
                page_and_y = Some((current.page, next_y));
            }
        }
        let (page, origin_y) = if let Some(reuse) = page_and_y {
            reuse
        } else {
            if self.pages >= MAX_ATLAS_PAGES {
                self.overflowed = true;
                return Err(FRET_ERR_CAPACITY);
            }
            let page = self.pages;
            self.pages = self.pages.checked_add(1).ok_or(FRET_ERR_CAPACITY)?;
            (page, 0)
        };
        let index = self.shelves.len();
        self.shelves.push(Shelf {
            page,
            origin_y,
            width: 0,
            height: 0,
            dirty_x: 0,
            dirty_height: 0,
            op_index: 0,
            dirty: false,
            color,
            private,
        })?;
        self.open[class] = Some(index);
        Ok(index)
    }

    pub fn finish(&mut self) -> FretResult<()> {
        if self.dirty_shelves.is_empty() {
            return Ok(());
        }
        self.ops.reserve(self.dirty_shelves.len())?;
        let mut total_staging = self.staging.len();
        for &shelf_idx in &*self.dirty_shelves {
            let shelf = self.shelves[shelf_idx];
            let dirty_width = shelf.width - shelf.dirty_x;
            let bytes_per_pixel = if shelf.color { 4 } else { 1 };
            let row_pitch = (dirty_width * bytes_per_pixel).next_multiple_of(ROW_ALIGNMENT);
            let start = total_staging
                .checked_next_multiple_of(PLACEMENT_ALIGNMENT as usize)
                .ok_or(FRET_ERR_CAPACITY)?;
            let range = FretRange32::new(start, (row_pitch * shelf.dirty_height) as usize)?;
            total_staging = start
                .checked_add(range.count as usize)
                .ok_or(FRET_ERR_CAPACITY)?;
        }
        self.staging.reserve(total_staging - self.staging.len())?;

        // All allocations for ops and staging have succeeded; commit the upload records atomically.
        for op_idx in 0..self.dirty_shelves.len() {
            let shelf_idx = self.dirty_shelves[op_idx];
            let shelf = &mut self.shelves[shelf_idx];
            shelf.op_index = op_idx as u32;
            let dirty_width = shelf.width - shelf.dirty_x;
            let dirty_height = shelf.dirty_height;
            let (format, bytes_per_pixel) = if shelf.color {
                (FRET_FORMAT_RGBA8_UNORM_SRGB, 4)
            } else {
                (FRET_FORMAT_R8_UNORM, 1)
            };
            let row_pitch = (dirty_width * bytes_per_pixel).next_multiple_of(ROW_ALIGNMENT);
            let start = self
                .staging
                .len()
                .checked_next_multiple_of(PLACEMENT_ALIGNMENT as usize)
                .expect("pre-validated staging alignment");
            let staging = FretRange32::new(start, (row_pitch * dirty_height) as usize)
                .expect("pre-validated staging range");
            self.staging
                .resize(start + staging.count as usize, 0)
                .expect("pre-reserved staging capacity");
            let reset_flag = if op_idx == 0 && self.reset_pending {
                FRET_ATLAS_RESET
            } else {
                0
            };
            self.ops.push_reserved(FretAtlasOp {
                page: shelf.page,
                format,
                flags: (if shelf.private { FRET_ATLAS_PRIVATE } else { 0 }) | reset_flag,
                page_extent: [PAGE_SIDE; 2],
                origin: [shelf.dirty_x, shelf.origin_y],
                extent: [dirty_width, dirty_height],
                row_pitch,
                staging,
            });
        }

        for tile in &*self.tiles {
            let op_index = self.shelves[tile.shelf].op_index as usize;
            let op = self.ops[op_index];
            let bytes_per_pixel = if op.format == FRET_FORMAT_R8_UNORM {
                1
            } else {
                4
            };
            let local_x = tile.x - op.origin[0];
            let packed_pitch = (tile.width * bytes_per_pixel) as usize;
            let start = op.staging.start as usize + ((local_x + 1) * bytes_per_pixel) as usize;
            for row in 0..tile.height as usize {
                let source = tile.source + row * packed_pitch;
                let target = start + (row + 1) * op.row_pitch as usize;
                self.staging[target..target + packed_pitch]
                    .copy_from_slice(&self.pixels[source..source + packed_pitch]);
            }
        }

        for &shelf_idx in &*self.dirty_shelves {
            let shelf = &mut self.shelves[shelf_idx];
            shelf.dirty = false;
            shelf.dirty_x = shelf.width;
            shelf.dirty_height = 0;
        }
        self.dirty_shelves.clear();
        self.reset_pending = false;
        self.mutated_this_frame = false;
        Ok(())
    }
}
