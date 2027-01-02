//! Compact storage records gathered in batch order into one GPU instance stream.

use std::ops::Range;

use bytemuck::{Pod, Zeroable, cast_slice};
use fret_render::{
    BgImagePaint, Color, ColorMatrix, GradientPayloadIndex, NineSliceStyle, Rect, SpriteRadialFill,
    TexturePaint, UvRect,
};

use crate::batch::{Batch, Batcher, DrawPipeline, PreparedOp, PreparedOp::Draw};

pub(super) type Word = [u32; 4];

const UPLOAD_GAP_WORDS: usize = 1536 / size_of::<Word>();
const MIN_INCREMENTAL_WORDS: usize = 2048 / size_of::<Word>();
const GLYPH_CHUNK: usize = 32;
const GLYPH_SLACK: usize = 4;
const GLYPH_STRIDE: usize = size_of::<GlyphInstance>() / size_of::<Word>();
pub(super) const SCROLL_OVERSCAN: f32 = 256.0;

/// Packs the exact exponent in the high 24 bits of a style or rounded clip flag word.
pub(super) fn corner_exponent_bits(smoothing: f32) -> u32 {
    (fret_render::corner_exponent(smoothing).to_bits() - 2.0_f32.to_bits()) << 8
}

/// These records match the word layouts read by the built-in shaders.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct QuadInstance {
    pub bounds: Rect,
    // Solid RGBA, or an indexed gradient reference in the first word.
    pub fill: [f32; 4],
    pub effects: [f32; 4],
    // Clip, contour, decoration, and optional scroll group references.
    pub meta: Word,
}

impl QuadInstance {
    pub(super) fn fill_word(fill: Color, gradient: Option<GradientPayloadIndex>) -> [f32; 4] {
        gradient.map_or_else(
            || fill.to_array(),
            |index| [f32::from_bits(index.index()), 0.0, 0.0, 0.0],
        )
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct QuadContour {
    pub border_color: [f32; 4],
    pub radii: [f32; 4],
    pub widths: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct GlyphInstance {
    pub bounds: Rect,
    pub color: [f32; 4],
    // Clip or auxiliary paint handle, two packed texel coordinates, and GlyphMaskMeta.
    pub meta: Word,
}

/// Run-wide data for the optional paint record read by glyph.wgsl.
pub(super) struct GlyphAux<'a> {
    pub gradient: Option<(fret_render::GradientView<'a>, Rect)>,
    pub stroke: f32,
    pub shadow: f32,
    pub glow: f32,
    pub payload: Option<[Word; 4]>,
    pub count: u32,
}

#[derive(Default)]
pub(super) struct GlyphRunRecords {
    handles: [u32; 8],
    gradient: Option<(u32, u32)>,
}

impl GlyphAux<'_> {
    pub fn encode(
        &self,
        instances: &mut Instances,
        mask: fret_render::GlyphMaskMeta,
        clip: u32,
        index: u32,
        records: &mut GlyphRunRecords,
    ) -> (u32, u32) {
        let gradient = self
            .gradient
            .filter(|_| mask.kind() != fret_render::glyph::GlyphMaskKind::ColorBitmap);
        let stroke = if mask.is_multi_channel_distance() {
            self.stroke
        } else {
            0.0
        };
        if gradient.is_none()
            && stroke == 0.0
            && self.shadow == 0.0
            && self.glow == 0.0
            && self.payload.is_none()
        {
            return (clip, mask.bits());
        }
        // Within a run, clipping can be elided per glyph. A color bitmap or
        // coverage fallback can also suppress gradient or analytic stroke.
        let key = usize::from(clip != 0)
            | (usize::from(gradient.is_some()) << 1)
            | (usize::from(stroke > 0.0) << 2);
        if self.payload.is_some() || records.handles[key] == 0 {
            // A material needs a per-glyph index, but all paint records can
            // reference one run-local gradient using a one-based aux handle.
            let (table, packed) = gradient.map_or((0, 0), |(gradient, bounds)| {
                *records.gradient.get_or_insert_with(|| {
                    let mut packed = 0;
                    let table = instances.write_extra(|words| {
                        words.push(bytemuck::cast(bounds));
                        packed = super::quad_style::write_gradient(words, gradient);
                    });
                    (table, packed)
                })
            });
            records.handles[key] = instances.write_extra(|words| {
                words.push([clip, table, stroke.to_bits(), self.shadow.to_bits()]);
                words.push([self.glow.to_bits(), packed, 0, 0]);
                if let Some(slots) = &self.payload {
                    words.push([index, self.count, 0, 0]);
                    words.extend_from_slice(slots);
                }
            });
        }
        (records.handles[key], mask.bits() | GlyphInstance::AUX_FLAG)
    }
}

impl GlyphInstance {
    pub(super) const AUX_FLAG: u32 = fret_render::GlyphMaskMeta::GLYPH_AUX;
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct ImageInstance {
    pub bounds: Rect,
    pub tint: [f32; 4],
    pub uv: [f32; 4],
    // Clip, flags, and optional primitive-specific payload.
    pub meta: Word,
}

impl ImageInstance {
    // Premultiplied color with sampling clamped to the occupied layer texels.
    pub(super) const ISOLATED_LAYER_FLAGS: u32 = 1 | 4;
    pub(super) const NEAREST: u32 = 1 << 11;
    pub(super) const EXPAND_AFFINE_EDGE: u32 = 1 << 12;
    // Sprites saturate unit coordinates and bypass external-image dithering.
    const SPRITE: u32 = 1 << 13;

    pub fn new(bounds: Rect, tint: Color, uv: UvRect, clip: u32, flags: u32) -> Self {
        Self {
            bounds,
            tint: tint.to_array(),
            uv: [uv.u0, uv.v0, uv.u1, uv.v1],
            meta: [clip, flags, 0, 0],
        }
    }

    pub(super) fn with_bg_image(mut self, paint: BgImagePaint) -> Self {
        self.meta[1] |= u32::from(paint.rtl()) << 2;
        self.meta[2] = paint.index().index();
        self.meta[3] = unit_opacity(paint.opacity()).to_bits();
        self
    }

    pub(super) fn with_sprite_paint(
        mut self,
        paint: TexturePaint,
        instances: &mut Instances,
    ) -> Self {
        self.meta[1] |= Self::SPRITE;
        let style = paint.nine_slice_style;
        let insets = paint.nine_slice.unwrap_or_default().sanitized();
        let widths = insets.to_array();
        if widths != [0.0; 4] || style != NineSliceStyle::default() {
            self.meta[1] |= (style.horizontal_stretch as u32) << 5
                | (style.vertical_stretch as u32) << 7
                | u32::from(style.omit_center) << 9;
            self.meta[2] = instances.extra(&widths);
            self.meta[3] = insets.inset_scale.to_bits();
        }
        if let Some(fill) = paint
            .radial_fill
            .map(SpriteRadialFill::sanitized)
            .filter(|fill| fill.amount() < 1.0)
        {
            self.meta[1] |= 1 << 10;
            self.meta[3] = instances.extra(&[
                insets.inset_scale,
                fill.amount(),
                fill.start_angle(),
                if fill.clockwise() { 1.0 } else { -1.0 },
            ]);
        }
        self
    }
}

pub(super) fn unit_opacity(opacity: f32) -> f32 {
    if opacity.is_nan() {
        0.0
    } else {
        opacity.clamp(0.0, 1.0)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct MaterialInstance {
    pub bounds: Rect,
    pub payload: [Word; 4],
    pub clip: u32,
    pub payload_len: u32,
    pub opacity: f32,
    pub reserved: u32,
}

const _: () = {
    assert!(size_of::<QuadInstance>() == 64);
    assert!(size_of::<GlyphInstance>() == 48);
    assert!(size_of::<ImageInstance>() == 64);
    assert!(size_of::<MaterialInstance>() == 96);
};

impl PreparedOp {
    fn words(self) -> u32 {
        let bytes = match self {
            Draw(DrawPipeline::SimpleQuad | DrawPipeline::Quad | DrawPipeline::GradientQuad) => {
                size_of::<QuadInstance>()
            }
            Draw(
                DrawPipeline::Glyph(_)
                | DrawPipeline::PrivateGlyph(_)
                | DrawPipeline::MaterialGlyph(..),
            ) => size_of::<GlyphInstance>(),
            Draw(
                DrawPipeline::Sprite(_) | DrawPipeline::BgImage(_) | DrawPipeline::External(_),
            )
            | Self::Backdrop(_)
            | Self::Layer(_) => size_of::<ImageInstance>(),
            Draw(DrawPipeline::Custom(_) | DrawPipeline::BackdropCustom(..)) => {
                size_of::<MaterialInstance>()
            }
            Self::RenderSlot(_) => 0,
        };
        (bytes / size_of::<Word>()) as u32
    }
}

#[derive(Debug, Default)]
pub(super) struct Instances {
    words: Vec<Word>,
    offsets: Vec<u32>,
    extra: Vec<Word>,
    batches: Vec<PackedBatch>,
    glyph_chunks: Vec<GlyphChunk>,
    extra_start: u32,
}

#[derive(Debug, Clone)]
struct PackedBatch {
    op: PreparedOp,
    first: u32,
    slack: u32,
    glyph_chunks: Range<usize>,
}

#[derive(Debug, Clone, Copy)]
struct GlyphChunk {
    used: usize,
    capacity: usize,
}

#[derive(Debug, Default)]
pub(super) struct UploadCache {
    pub instances: UploadBuffer,
    pub clips: UploadBuffer,
    batches: Vec<PackedBatch>,
    glyph_chunks: Vec<GlyphChunk>,
    capacity: fret_render::capacity::CapacityWindow<6>,
}

#[derive(Debug, Default)]
pub(super) struct UploadBuffer {
    pub(super) words: Vec<Word>,
    pub(super) dirty: Vec<Range<usize>>,
}

#[derive(Debug)]
pub(super) struct ScrollGroup {
    pub command: usize,
    pub parent: [f32; 2],
    pub anchor: [f32; 2],
}

impl ScrollGroup {
    pub fn offset_word(&self, translation: [f32; 2], scale: f32) -> Option<Word> {
        let world: [f32; 2] = std::array::from_fn(|axis| self.parent[axis] + translation[axis]);
        let (high, low) = split_scroll_pixels(world, scale);
        (translation
            .into_iter()
            .zip(self.anchor)
            .all(|(actual, anchor)| ((actual - anchor) * scale).abs() <= SCROLL_OVERSCAN)
            && high.into_iter().all(f32::is_finite))
        .then(|| bytemuck::cast([high[0], high[1], low[0], low[1]]))
    }
}

// Keep the fractional remainder of the CPU's f64 pixel conversion. At a half-pixel
// edge the vertex shader needs it to make the same snap decision as PixelSnap.
pub(super) fn split_scroll_pixels<const N: usize>(
    logical: [f32; N],
    scale: f32,
) -> ([f32; N], [f32; N]) {
    let pixels = logical.map(|value| f64::from(value) * f64::from(scale));
    let high = pixels.map(|value| value as f32);
    let low = std::array::from_fn(|i| (pixels[i] - f64::from(high[i])) as f32);
    (high, low)
}

struct UploadWriter<'a> {
    buffer: &'a mut UploadBuffer,
    previous_len: usize,
    incremental: bool,
    cursor: usize,
}

impl Instances {
    pub fn clear(&mut self) {
        self.words.clear();
        self.offsets.clear();
        self.extra.clear();
        self.batches.clear();
        self.glyph_chunks.clear();
    }

    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    #[inline]
    pub fn push(&mut self, instance: &impl Pod) {
        self.offsets.push(self.words.len() as u32);
        self.words
            .extend_from_slice(cast_slice(std::slice::from_ref(instance)));
    }

    pub fn push_marker(&mut self) {
        self.offsets.push(self.words.len() as u32);
    }

    pub fn set_bounds(&mut self, index: usize, bounds: Rect) {
        self.words[self.offsets[index] as usize] = bytemuck::cast(bounds);
    }

    pub fn set_image_uv(&mut self, index: usize, uv: UvRect) {
        self.words[self.offsets[index] as usize + 2] = bytemuck::cast(uv);
    }

    pub(super) fn set_layer_filter(&mut self, index: usize, matrix: &ColorMatrix, clip: u32) {
        let [red, green, blue, alpha] = matrix.rows.map(|[r, g, b, a, _]| [r, g, b, a]);
        let bias = matrix.rows.map(|row| row[4]);
        let record = self.extra(&[red, green, blue, alpha, bias]);
        let refs = &mut self.words[self.offsets[index] as usize + 3];
        refs[2] = record;
        refs[3] = clip;
    }

    pub fn extra(&mut self, record: &impl Pod) -> u32 {
        self.write_extra(|words| {
            words.extend_from_slice(cast_slice(std::slice::from_ref(record)));
        })
    }

    pub fn write_extra(&mut self, write: impl FnOnce(&mut Vec<Word>)) -> u32 {
        let index = self.extra.len() as u32 + 1;
        write(&mut self.extra);
        index
    }

    pub fn extra_start(&self) -> u32 {
        self.extra_start
    }

    pub(super) fn reserve_scroll_offsets(&mut self, groups: usize) {
        self.extra.resize(groups, [0; 4]);
    }

    pub(super) fn set_scroll_offset(&mut self, group: usize, word: Word) {
        self.extra[group] = word;
    }

    /// Align each batch so first-instance is an index in its shader's record stride.
    #[cfg(test)]
    pub fn pack(&mut self, batches: &[Batch]) -> u64 {
        self.assign_ranges(batches, &[], false, None)
    }

    pub(super) fn pack_for_upload(
        &mut self,
        batcher: &Batcher,
        previous: Option<&UploadCache>,
        limit: u64,
    ) -> u64 {
        let slack = self.words.len() >= MIN_INCREMENTAL_WORDS;
        let size = self.assign_ranges(&batcher.batches, &batcher.permutation, slack, previous);
        if size > limit && slack {
            self.assign_ranges(&batcher.batches, &batcher.permutation, false, None)
        } else {
            size
        }
    }

    fn assign_ranges(
        &mut self,
        batches: &[Batch],
        permutation: &[u32],
        slack: bool,
        previous: Option<&UploadCache>,
    ) -> u64 {
        self.batches.clear();
        self.glyph_chunks.clear();
        let mut offset = 0_u32;
        for (index, batch) in batches.iter().enumerate() {
            let stride = batch.key.op.words();
            let first = if stride == 0 {
                0
            } else {
                offset.div_ceil(stride)
            };
            let start = self.glyph_chunks.len();
            let count = batch.end - batch.start;
            if slack
                && count != 0
                && matches!(
                    batch.key.op,
                    Draw(DrawPipeline::Glyph(_))
                        | Draw(DrawPipeline::PrivateGlyph(_))
                        | Draw(DrawPipeline::MaterialGlyph(..))
                )
            {
                let entries = &permutation[batch.start as usize..batch.end as usize];
                if !previous.is_some_and(|previous| {
                    self.keep_glyph_chunks(index, batch.key.op, first, entries, previous)
                }) {
                    for chunk in entries.chunks(GLYPH_CHUNK) {
                        self.glyph_chunks.push(GlyphChunk {
                            used: chunk.len(),
                            capacity: chunk.len() + GLYPH_SLACK,
                        });
                    }
                }
            }
            let glyph_chunks = start..self.glyph_chunks.len();
            let slack = self.glyph_chunks[glyph_chunks.clone()]
                .iter()
                .map(|chunk| (chunk.capacity - chunk.used) as u32)
                .sum::<u32>();
            self.batches.push(PackedBatch {
                op: batch.key.op,
                first,
                slack,
                glyph_chunks,
            });
            if stride != 0 {
                offset = (first + count + slack) * stride;
            }
        }
        self.extra_start = offset;
        (u64::from(offset) + self.extra.len() as u64) * size_of::<Word>() as u64
    }

    fn keep_glyph_chunks(
        &mut self,
        index: usize,
        op: PreparedOp,
        first: u32,
        entries: &[u32],
        previous: &UploadCache,
    ) -> bool {
        let Some(batch) = previous
            .batches
            .get(index)
            .filter(|batch| batch.first == first && batch.op == op)
        else {
            return false;
        };
        let chunks = &previous.glyph_chunks[batch.glyph_chunks.clone()];
        if chunks.is_empty() {
            return false;
        }
        let old_count = chunks.iter().map(|chunk| chunk.used).sum::<usize>();
        if entries.len() == old_count {
            self.glyph_chunks.extend_from_slice(chunks);
            return true;
        }
        let mut pending = entries.iter().rev().copied();
        let mut old_end = first as usize + old_count + batch.slack as usize;
        // Pin the equal suffix in place. A length change that straddles chunks
        // can be absorbed by the first changed chunk that has room for it.
        for (index, chunk) in chunks.iter().enumerate().rev() {
            old_end -= chunk.capacity;
            let first_word = old_end * GLYPH_STRIDE;
            let last_word = first_word + chunk.used * GLYPH_STRIDE;
            let old = &previous.instances.words[first_word..last_word];
            let (records, _) = old.as_chunks::<GLYPH_STRIDE>();
            let matched = records.iter().rev().all(|record| {
                pending
                    .next()
                    .is_some_and(|entry| self.record(entry, GLYPH_STRIDE) == record)
            });
            if !matched || index == 0 {
                let Some(used) = (chunk.used + entries.len())
                    .checked_sub(old_count)
                    .filter(|&used| used <= chunk.capacity)
                else {
                    return false;
                };
                let start = self.glyph_chunks.len();
                self.glyph_chunks.extend_from_slice(chunks);
                self.glyph_chunks[start + index].used = used;
                return true;
            }
        }
        false
    }

    pub fn range(&self, index: usize, count: u32) -> Range<u32> {
        let batch = &self.batches[index];
        batch.first..batch.first + count + batch.slack
    }

    pub(super) fn stage(&self, batcher: &Batcher, cache: &mut UploadCache, incremental: bool) {
        let mut writer = cache
            .instances
            .writer(self.extra_start as usize + self.extra.len(), incremental);
        for (batch, packed) in batcher.batches.iter().zip(&self.batches) {
            let stride = batch.key.op.words() as usize;
            if stride == 0 {
                continue;
            }
            writer.pad(packed.first as usize * stride - writer.cursor);
            let mut entries = &batcher.permutation[batch.start as usize..batch.end as usize];
            if packed.glyph_chunks.is_empty() {
                for &entry in entries {
                    writer.write(self.record(entry, stride));
                }
            } else {
                for chunk in &self.glyph_chunks[packed.glyph_chunks.clone()] {
                    let (used, remaining) = entries.split_at(chunk.used);
                    for &entry in used {
                        writer.write(self.record(entry, stride));
                    }
                    writer.pad((chunk.capacity - chunk.used) * stride);
                    entries = remaining;
                }
            }
        }
        writer.write(&self.extra);
        cache.batches.clone_from(&self.batches);
        cache.glyph_chunks.clone_from(&self.glyph_chunks);
    }

    fn contour_is_elliptical(&self, contour: u32, half_size: [f32; 2]) -> bool {
        let Some(base) = contour.checked_sub(1) else {
            return false;
        };
        let base = base as usize;
        // Clamp radii in the exact same order as sdf_quad.wgsl before checking asymmetry.
        let max_radius = half_size[0].min(half_size[1]);
        let radii = bytemuck::cast::<Word, [f32; 4]>(self.extra[base + 1])
            .map(|radius| radius.min(max_radius));
        let widths: [f32; 4] = bytemuck::cast(self.extra[base + 2]);
        let asymmetric = widths[0] != widths[1] || widths[0] != widths[2] || widths[0] != widths[3];
        if !asymmetric {
            return false;
        }
        let wx = [widths[0], widths[1], widths[1], widths[0]];
        let wy = [widths[2], widths[2], widths[3], widths[3]];
        (0..4).any(|i| radii[i] > wx[i].max(wy[i]))
    }

    // Inspect the live records in batch order. Upload slack may contain old instances.
    pub(super) fn simple_quad_kind(
        &self,
        batch: &Batch,
        batcher: &Batcher,
        clips: &[super::clip::GpuClip],
    ) -> u32 {
        use super::UsedPipelines;
        let entries = &batcher.permutation[batch.start as usize..batch.end as usize];
        for &entry in entries {
            let clip = self.record(entry, 4)[3][0];
            if !super::clip::clip_chain_is_simple(clip, clips) {
                return UsedPipelines::SIMPLE_QUAD_CLIPPED;
            }
        }
        UsedPipelines::SIMPLE_QUAD
    }

    // Inspect the live records in batch order. Upload slack may contain old instances.
    pub(super) fn quad_kind(
        &self,
        batch: &Batch,
        batcher: &Batcher,
        clips: &[super::clip::GpuClip],
    ) -> u32 {
        use super::UsedPipelines;
        let entries = &batcher.permutation[batch.start as usize..batch.end as usize];
        let mut kind = UsedPipelines::ROUNDED_QUAD;
        for &entry in entries {
            let words = self.record(entry, 4);
            let bounds: [f32; 4] = bytemuck::cast(words[0]);
            let half_size = [bounds[2] * 0.5, bounds[3] * 0.5];
            let [clip, contour, decoration, scroll_or_ring] = words[3];
            let flags = words[2][1];
            if super::quad_style::requires_full_quad(flags, scroll_or_ring) {
                return UsedPipelines::QUAD;
            }
            if !super::clip::clip_chain_is_simple(clip, clips)
                || self.contour_is_elliptical(contour, half_size)
            {
                kind |= UsedPipelines::COMPLEX_QUAD_SHAPE;
            }
            if decoration != 0 {
                let ring_clip_is_rect = super::clip::clip_is_rect(scroll_or_ring, clips);
                // The one-based handle indexes the second word of the record directly.
                kind |= super::quad_style::decoration_kind(
                    flags,
                    self.extra[decoration as usize],
                    ring_clip_is_rect,
                );
                if kind & UsedPipelines::QUAD != 0 {
                    return UsedPipelines::QUAD;
                }
            }
        }
        kind
    }

    pub(super) fn raster_kind(
        &self,
        batch: &Batch,
        batcher: &Batcher,
        clips: &[super::clip::GpuClip],
    ) -> u32 {
        use super::UsedPipelines;
        use fret_render::glyph::GlyphMaskKind;
        let entries = &batcher.permutation[batch.start as usize..batch.end as usize];
        let mut kind = UsedPipelines::SIMPLE_GLYPH;
        for &entry in entries {
            let meta = self.record(entry, GLYPH_STRIDE)[2];
            let flags = meta[3];
            if flags & GlyphInstance::AUX_FLAG != 0
                || flags & 3 == GlyphMaskKind::ColorBitmap as u32
            {
                return UsedPipelines::GLYPH;
            }
            if !super::clip::clip_chain_is_simple(meta[0], clips) {
                kind = UsedPipelines::SIMPLE_GLYPH_CLIPPED;
            }
        }
        kind
    }

    pub(super) fn simple_images(
        &self,
        batch: &Batch,
        batcher: &Batcher,
        clips: &[super::clip::GpuClip],
    ) -> bool {
        let entries = &batcher.permutation[batch.start as usize..batch.end as usize];
        entries.iter().all(|&entry| {
            let [clip, flags, payload, extra] = self.record(entry, 4)[3];
            let allowed = 1 | ImageInstance::SPRITE | ImageInstance::NEAREST;
            (flags == ImageInstance::ISOLATED_LAYER_FLAGS || flags & !allowed == 0)
                && payload == 0
                && extra == 0
                && (clip == 0 || clips[clip as usize - 1].is_rect())
        })
    }

    fn record(&self, entry: u32, stride: usize) -> &[Word] {
        let start = self.offsets[entry as usize] as usize;
        &self.words[start..start + stride]
    }
}

pub(super) fn incremental_upload(size: u64) -> bool {
    size >= (MIN_INCREMENTAL_WORDS * size_of::<Word>()) as u64
}

impl UploadBuffer {
    fn writer(&mut self, len: usize, incremental: bool) -> UploadWriter<'_> {
        let previous_len = self.words.len();
        self.words.resize(len, [0; 4]);
        self.dirty.clear();
        if !incremental && len != 0 {
            self.dirty.push(0..len);
        }
        UploadWriter {
            buffer: self,
            previous_len,
            incremental,
            cursor: 0,
        }
    }

    pub(super) fn stage(&mut self, data: &[Word], incremental: bool) {
        self.writer(data.len(), incremental).write(data);
    }

    pub(super) fn update_scroll_offsets(
        &mut self,
        start: u32,
        groups: &[ScrollGroup],
        offsets: &[(usize, [f32; 2])],
        scale: f32,
    ) -> Result<(), super::RenderError> {
        self.dirty.clear();
        for (index, (group, &(_, offset))) in groups.iter().zip(offsets).enumerate() {
            let index = start as usize + index;
            let word = group
                .offset_word(offset, scale)
                .ok_or(super::RenderError::InvalidDrawPayload)?;
            if self.words[index] != word {
                self.words[index] = word;
                if let Some(range) = self.dirty.last_mut().filter(|range| range.end == index) {
                    range.end += 1;
                } else {
                    self.dirty.push(index..index + 1);
                }
            }
        }
        Ok(())
    }

    pub(super) fn writes(&self) -> impl Iterator<Item = (u64, &[u8])> {
        self.dirty.iter().map(|range| {
            (
                (range.start * size_of::<Word>()) as u64,
                cast_slice(&self.words[range.clone()]),
            )
        })
    }
}

impl UploadWriter<'_> {
    fn write(&mut self, data: &[Word]) {
        let end = self.cursor + data.len();
        let target = &mut self.buffer.words[self.cursor..end];
        if self.incremental {
            let dirty = &mut self.buffer.dirty;
            for (index, (before, after)) in target.iter().zip(data).enumerate() {
                let word = self.cursor + index;
                if word >= self.previous_len || before != after {
                    if let Some(last) = dirty
                        .last_mut()
                        .filter(|last| word - last.end <= UPLOAD_GAP_WORDS)
                    {
                        last.end = word + 1;
                    } else {
                        dirty.push(word..word + 1);
                    }
                }
            }
        }
        target.copy_from_slice(data);
        self.cursor = end;
    }

    fn pad(&mut self, words: usize) {
        // A cleared glyph has zero area and cannot leave ink in the slack slots.
        const ZERO: [Word; (GLYPH_CHUNK + GLYPH_SLACK) * GLYPH_STRIDE] =
            [[0; 4]; (GLYPH_CHUNK + GLYPH_SLACK) * GLYPH_STRIDE];
        self.write(&ZERO[..words]);
    }
}

impl UploadCache {
    pub(super) fn observe(&mut self) {
        macro_rules! trim {
            ($($column:expr),+ $(,)?) => {
                if let Some(peak) = self.capacity.observe([$($column.len()),+]) {
                    let mut peak = peak.into_iter();
                    $(if let Some(target) = fret_render::capacity::trim_target($column.capacity(), peak.next().unwrap()) {
                        $column.shrink_to(target);
                    })+
                }
            };
        }
        trim!(
            self.instances.words,
            self.clips.words,
            self.instances.dirty,
            self.clips.dirty,
            self.batches,
            self.glyph_chunks
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        batch::{BatchKey, Batcher, Bounds},
        renderer::clip::GpuClip,
    };

    #[test]
    fn material_glyphs_share_the_gradient_across_indices_and_clip_elision() {
        use fret_render::{
            GlyphMaskMeta, Gradient, GradientColorSpace, GradientStop, glyph::GlyphMaskKind,
        };
        let gradient = Gradient::Linear {
            angle: 0.0,
            stops: [
                GradientStop {
                    offset: 0.0,
                    color: Color::WHITE,
                },
                GradientStop {
                    offset: 1.0,
                    color: Color::BLACK,
                },
            ]
            .into_iter()
            .collect(),
            color_space: GradientColorSpace::Linear,
        };
        let aux = GlyphAux {
            gradient: Some((gradient.as_view(), Rect::new(1., 2., 40., 10.))),
            stroke: 0.,
            shadow: 0.,
            glow: 0.,
            payload: Some([[0; 4]; 4]),
            count: 32,
        };
        let mut instances = Instances::default();
        let mut records = GlyphRunRecords::default();
        let mask = GlyphMaskMeta::new(GlyphMaskKind::MonochromeText, 16 * 16, false);
        for index in 0..aux.count {
            let before = instances.extra.len();
            let (handle, _) = aux.encode(&mut instances, mask, index % 2, index, &mut records);
            let base = handle as usize - 1;
            assert_eq!(instances.extra[base][1], 1);
            assert_eq!(instances.extra[base + 2][0], index);
            if index > 0 {
                assert_eq!(instances.extra.len() - before, 7);
            }
        }
    }

    #[test]
    fn b1_plain_instances_keep_two_batches_and_the_exact_upload_budget() {
        let mut batcher = Batcher::default();
        batcher.begin();
        for (count, row, op) in [
            (10_000, 0.0, Draw(DrawPipeline::SimpleQuad)),
            (2_000, 2.0, Draw(DrawPipeline::Glyph(0))),
        ] {
            for index in 0..count {
                batcher.push(
                    BatchKey::new(op, 0),
                    Bounds::from_rect(Rect::new(2.0 * index as f32, row, 1.0, 1.0)),
                );
            }
        }
        batcher.finish();
        let bytes = Instances::default().pack(&batcher.batches) + size_of::<GpuClip>() as u64;
        assert_eq!(batcher.batches.len(), 2);
        assert_eq!(bytes, 736_144);
    }

    #[test]
    fn clamped_pill_radii_with_asymmetric_borders_stay_on_decorated_flat() {
        use crate::renderer::{UsedPipelines, quad_style};
        use fret_render::{BackgroundClip, BorderWidths, Corners, QuadDecoration};

        let classify = |bounds: Rect, corners: Corners, widths: BorderWidths| -> UsedPipelines {
            let mut instances = Instances::default();
            let mut batcher = Batcher::default();
            batcher.begin();
            let decoration = QuadDecoration::default().with(|d| {
                d.background_clip = BackgroundClip::PaddingBox;
            });
            let packed = quad_style::pack_quad_style(
                Color::WHITE,
                widths,
                corners,
                1.0,
                Some((decoration.as_view(), false)),
                quad_style::QuadRasterStyle::default(),
            );
            let contour = packed
                .contour
                .map_or(0, |contour| instances.extra(&contour));
            let decoration_handle = packed
                .decoration
                .map_or(0, |extra| instances.write_extra(|words| extra.write(words)));
            let quad = QuadInstance {
                bounds,
                fill: Color::WHITE.to_array(),
                effects: packed.effects,
                meta: [0, contour, decoration_handle, 0],
            };
            instances.push(&quad);
            batcher.push(
                BatchKey::new(Draw(DrawPipeline::Quad), 0),
                Bounds::from_rect(bounds),
            );
            batcher.finish();
            let kind = instances.quad_kind(&batcher.batches[0], &batcher, &[]);
            let mut used = UsedPipelines::default();
            used.mark(kind);
            used.selected()
        };

        // 32x8 pill clamps corner radius 100 -> 4. With top/bottom widths >= 4 or left/right
        // widths >= 4 covering every rounded corner, the inner contour is not elliptical.
        assert_eq!(
            classify(
                Rect::new(0.0, 0.0, 32.0, 8.0),
                Corners::all(100.0),
                BorderWidths([1.0, 2.0, 4.0, 4.0]),
            ),
            UsedPipelines::default().merged({
                let mut u = UsedPipelines::default();
                u.mark(UsedPipelines::DECORATED_FLAT);
                u
            }),
        );
        assert_eq!(
            classify(
                Rect::new(0.0, 0.0, 32.0, 8.0),
                Corners {
                    top_left: 100.0,
                    top_right: 100.0,
                    bottom_right: 0.0,
                    bottom_left: 0.0,
                },
                BorderWidths([1.0, 2.0, 4.0, 0.0]),
            ),
            UsedPipelines::default().merged({
                let mut u = UsedPipelines::default();
                u.mark(UsedPipelines::DECORATED_FLAT);
                u
            }),
        );
        // When a clamped radius still exceeds max(wx, wy) on an asymmetric corner, promote.
        assert_eq!(
            classify(
                Rect::new(0.0, 0.0, 32.0, 8.0),
                Corners::all(100.0),
                BorderWidths([1.0, 2.0, 4.0, 0.0]),
            ),
            UsedPipelines::default().merged({
                let mut u = UsedPipelines::default();
                u.mark(UsedPipelines::DECORATED_QUAD);
                u
            }),
        );
    }
}
