use super::*;
use crate::raster::reserve_vec;

/// Stable CSR lists of root operations. A layer is a single entry pointing
/// to the complete original subtree. All bands use the same absolute grid.
#[derive(Default, Debug)]
pub(crate) struct Bins {
    pub rows: usize,
    offsets: Vec<u32>,
    indices: Vec<u32>,
}

impl Bins {
    pub fn strip_rows(extent: PixelRect) -> usize {
        ((1 << 18) / extent.width().max(1)).clamp(16, 64)
    }

    pub fn build(
        &mut self,
        extent: PixelRect,
        ops: &[Op],
        layers: &[Layer],
    ) -> Result<(), CpuRenderError> {
        self.rows = Self::strip_rows(extent);
        self.offsets.clear();
        let count = extent.height().div_ceil(self.rows);
        // Bound auxiliary storage even for extremely tall or heavily
        // overlapping scenes. A missing bin always means linear replay.
        if count <= 1 || count > 65536 || ops.len() > u32::MAX as usize {
            return Ok(());
        }
        reserve_vec(&mut self.offsets, count + 1)?;
        self.offsets.resize(count + 1, 0);
        let rows = self.rows;
        let roots = || {
            let mut cursor = 0;
            std::iter::from_fn(move || {
                let id = cursor;
                let bounds = match ops.get(id)? {
                    Op::Draw(draw) => {
                        cursor += 1;
                        draw.bounds
                    }
                    Op::Begin(index) => {
                        let layer = &layers[*index];
                        cursor = layer.end;
                        layer.bounds
                    }
                    Op::End(_) => unreachable!(),
                }
                .intersection(extent);
                let bins = if bounds.is_empty() {
                    0..0
                } else {
                    bounds.y0 as usize / rows..(bounds.y1 as usize).div_ceil(rows)
                };
                Some((id, bins))
            })
        };
        let mut total = 0;
        for (_, bins) in roots() {
            total += bins.len();
            if total > 1 << 20 {
                self.offsets.clear();
                return Ok(());
            }
            for i in bins {
                self.offsets[i + 1] += 1;
            }
        }
        for i in 1..=count {
            self.offsets[i] += self.offsets[i - 1];
        }
        reserve_vec(&mut self.indices, total)?;
        self.indices.resize(total, 0);
        // Insertion advances starts to exclusive ends. Shift them one
        // slot right to recover the prefix sums without a second buffer.
        for (id, bins) in roots() {
            for i in bins {
                self.indices[self.offsets[i] as usize] = id as u32;
                self.offsets[i] += 1;
            }
        }
        self.offsets.copy_within(0..count, 1);
        self.offsets[0] = 0;
        Ok(())
    }

    // A single bin already has paint order. For multi-bin halos start at
    // the earliest affected root, skipping entire subtrees in linear order.
    fn candidates(&self, rect: PixelRect) -> (Option<&[u32]>, usize) {
        if self.offsets.is_empty() {
            return (None, 0);
        }
        let first = rect.y0 as usize / self.rows;
        let end = (rect.y1 as usize).div_ceil(self.rows);
        let ids = &self.indices[self.offsets[first] as usize..self.offsets[end] as usize];
        if first + 1 == end || ids.is_empty() {
            return (Some(ids), 0);
        }
        let start = self.offsets[first..=end]
            .windows(2)
            .filter(|pair| pair[0] != pair[1])
            .map(|pair| self.indices[pair[0] as usize] as usize)
            .min()
            .unwrap();
        (None, start)
    }
}

impl Scene {
    pub fn roots(&self, bounds: PixelRect) -> impl Iterator<Item = usize> + Clone {
        let (ids, mut cursor) = self.bins.candidates(bounds);
        let mut binned = ids.map(|ids| ids.iter());
        std::iter::from_fn(move || {
            loop {
                let id = match &mut binned {
                    Some(iter) => *iter.next()? as usize,
                    None => cursor,
                };
                let visible = match self.ops.get(id)? {
                    Op::Draw(draw) => {
                        cursor = id + 1;
                        !draw.bounds.intersection(bounds).is_empty()
                    }
                    Op::Begin(index) => {
                        let layer = &self.layers[*index];
                        cursor = layer.end;
                        layer.visible && !layer.canvas_bounds(bounds, false).is_empty()
                    }
                    Op::End(_) => unreachable!(),
                };
                if visible {
                    return Some(id);
                }
            }
        })
    }
}
