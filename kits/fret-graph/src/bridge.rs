//! Jellyflow queries operate on Fret keys and pane-local samples.

use std::{hash::Hash, ops::Range, sync::Mutex};

use fret_canvas::ViewPanner;
use fret_core::input::edge_scroll::edge_scroll_velocity;
use fret_render::Rect;
use jellyflow::{CanvasPoint, CanvasRect, CanvasSize, HierarchicalSpatialIndex, ViewPoint};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{AutoPan, GraphPoint};

#[derive(Debug)]
pub(crate) struct SpatialLayer<Key> {
    index: HierarchicalSpatialIndex<Key>,
    unindexed: FxHashSet<Key>,
    // Jellyflow allocates a cell vector on each upsert. Stage only live keys
    // until commit and let the existing narrow phase test their current geometry.
    preview: FxHashMap<Key, Option<CanvasRect>>,
    staging: bool,
    scratch: Mutex<QueryScratch<Key>>,
}

impl<Key> Default for SpatialLayer<Key> {
    fn default() -> Self {
        Self {
            index: HierarchicalSpatialIndex::default(),
            unindexed: FxHashSet::default(),
            preview: FxHashMap::default(),
            staging: false,
            scratch: Mutex::default(),
        }
    }
}

impl<Key: Copy + Ord + Hash> SpatialLayer<Key> {
    pub(crate) fn index(&self) -> &HierarchicalSpatialIndex<Key> {
        &self.index
    }

    pub(crate) fn begin_preview(&mut self) {
        self.staging = true;
    }

    pub(crate) fn finish_preview(&mut self, commit: bool) {
        self.staging = false;
        let mut pending = std::mem::take(&mut self.preview);
        for (key, bounds) in pending.drain() {
            if commit {
                self.upsert(key, bounds);
            }
        }
        self.preview = pending;
    }

    pub(crate) fn upsert(&mut self, key: Key, bounds: Option<CanvasRect>) {
        if self.staging {
            self.preview.insert(key, bounds);
            return;
        }
        if let Some(bounds) = bounds {
            self.index.upsert(key, bounds);
        } else {
            self.index.remove(key);
        }
        if self.index.contains(key) {
            self.unindexed.remove(&key);
        } else {
            self.unindexed.insert(key);
        }
    }

    pub(crate) fn remove(&mut self, key: Key) {
        self.preview.remove(&key);
        self.index.remove(key);
        self.unindexed.remove(&key);
    }

    pub(crate) fn candidates<'layer>(
        &'layer self,
        bounds: Option<CanvasRect>,
        fallback: impl DoubleEndedIterator<Item = Key> + 'layer,
    ) -> impl DoubleEndedIterator<Item = Key> + 'layer {
        let keys = bounds.map(|bounds| {
            let mut scratch = std::mem::take(
                &mut *self
                    .scratch
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()),
            );
            self.index
                .query_rect_into(bounds, &mut scratch.keys, &mut scratch.seen);
            scratch.keys.extend(self.unindexed.iter().copied());
            scratch.keys.extend(self.preview.keys().copied());
            scratch.keys.sort_unstable();
            scratch.keys.dedup();
            QueryKeys {
                range: 0..scratch.keys.len(),
                scratch,
                pool: &self.scratch,
            }
        });
        let fallback = keys.is_none().then_some(fallback);
        keys.into_iter()
            .flatten()
            .chain(fallback.into_iter().flatten())
    }
}

#[derive(Debug)]
struct QueryScratch<Key> {
    keys: Vec<Key>,
    seen: FxHashSet<Key>,
}

impl<Key> Default for QueryScratch<Key> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            seen: FxHashSet::default(),
        }
    }
}

struct QueryKeys<'layer, Key> {
    range: Range<usize>,
    scratch: QueryScratch<Key>,
    pool: &'layer Mutex<QueryScratch<Key>>,
}

impl<Key: Copy> Iterator for QueryKeys<'_, Key> {
    type Item = Key;

    fn next(&mut self) -> Option<Key> {
        self.range.next().map(|index| self.scratch.keys[index])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.range.size_hint()
    }
}

impl<Key: Copy> DoubleEndedIterator for QueryKeys<'_, Key> {
    fn next_back(&mut self) -> Option<Key> {
        self.range.next_back().map(|index| self.scratch.keys[index])
    }
}

impl<Key> Drop for QueryKeys<'_, Key> {
    fn drop(&mut self) {
        let mut pool = self.pool.lock().unwrap_or_else(|error| error.into_inner());
        if self.scratch.keys.capacity() > pool.keys.capacity() {
            std::mem::swap(&mut pool.keys, &mut self.scratch.keys);
        }
        if self.scratch.seen.capacity() > pool.seen.capacity() {
            std::mem::swap(&mut pool.seen, &mut self.scratch.seen);
        }
    }
}

/// Includes rounding slack for projecting the card origin and size separately.
pub(crate) fn canvas_rect(rect: Rect) -> Option<CanvasRect> {
    let [left, top, width, height] = [rect.x, rect.y, rect.width, rect.height].map(f64::from);
    let [pad_x, pad_y] = [width, height].map(|extent| extent * f64::from(f32::EPSILON) * 2.0);
    canvas_bounds(
        [left - pad_x, top - pad_y],
        [left + width + pad_x, top + height + pad_y],
    )
}

pub(crate) fn canvas_bounds(min: [f64; 2], max: [f64; 2]) -> Option<CanvasRect> {
    let axis = |min: f64, max: f64| {
        let (mut start, mut end) = (min as f32, max as f32);
        if f64::from(start) > min {
            start = start.next_down();
        }
        if f64::from(end) < max {
            end = end.next_up();
        }
        let mut span = end - start;
        if f64::from(start) + f64::from(span) < f64::from(end) {
            span = span.next_up();
        }
        (min <= max && span.is_finite() && start.is_finite() && end.is_finite())
            .then_some((start, span))
    };
    let (left, width) = axis(min[0], max[0])?;
    let (top, height) = axis(min[1], max[1])?;
    let rect = CanvasRect::new(CanvasPoint::new(left, top), CanvasSize::new(width, height));
    rect.is_finite().then_some(rect)
}

pub(crate) fn query_bounds(view: &ViewPanner, screen: Rect, padding: f64) -> Option<CanvasRect> {
    // The final screen-space distance rounds to f32, including the subtraction at the threshold.
    let padding = padding * (1.0 + f64::from(f32::EPSILON));
    let lower = |value: f64| f64::from((value as f32).next_down());
    let upper = |value: f64| f64::from((value as f32).next_up());
    let [left, top, width, height] =
        [screen.x, screen.y, screen.width, screen.height].map(f64::from);
    // The inverse projection can round onto a cell boundary after the screen-space expansion.
    canvas_bounds(
        view.screen_to_data([lower(left - padding), lower(top - padding)])
            .map(f64::next_down),
        view.screen_to_data([upper(left + width + padding), upper(top + height + padding)])
            .map(f64::next_up),
    )
}

pub(crate) fn screen_distance(from: GraphPoint, to: GraphPoint) -> f32 {
    ViewPoint::new(from[0], from[1]).distance_to(ViewPoint::new(to[0], to[1]))
}

/// Samples the edge ramp independently for each pane axis in logical pixels per second.
pub(crate) fn auto_pan_velocity(pane: Rect, position: GraphPoint, config: AutoPan) -> GraphPoint {
    let [left, top, width, height] = [pane.x, pane.y, pane.width, pane.height].map(f64::from);
    let velocity = |position, start, extent| {
        edge_scroll_velocity(
            f64::from(position) - start,
            extent,
            f64::from(config.margin),
            f64::from(config.speed),
        ) as f32
    };
    [
        velocity(position[0], left, width),
        velocity(position[1], top, height),
    ]
}
