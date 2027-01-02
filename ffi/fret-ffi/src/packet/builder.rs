use std::{fmt, ptr, slice};

use fret_render::{
    Affine2d, BlendMode, ClipContour, ClipShape, DrawCmd, DrawList, FontResolver, FontScope,
    PixelSnap, Rect,
};

use crate::{
    abi::{
        FRET_ERR_CAPACITY, FRET_ERR_INVALID_ARGUMENT, FRET_ERR_UNSUPPORTED, FretBytes, FretResult,
    },
    arena::{Allocator, Buffer},
};

use super::{atlas::Atlas, paint::TextRaster, types::*};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Pixels([u32; 4]);

impl Pixels {
    pub fn empty(self) -> bool {
        self.0[2] == 0 || self.0[3] == 0
    }

    pub fn origin(self) -> [u32; 2] {
        [self.0[0], self.0[1]]
    }

    pub fn extent(self) -> [u32; 2] {
        [self.0[2], self.0[3]]
    }

    fn end(self) -> [u32; 2] {
        [self.0[0] + self.0[2], self.0[1] + self.0[3]]
    }

    fn intersection(self, other: Self) -> Self {
        let [x, y] = self.origin();
        let [x2, y2] = self.end();
        let [ox, oy] = other.origin();
        let [ox2, oy2] = other.end();
        let (x, y) = (x.max(ox), y.max(oy));
        Self([
            x,
            y,
            x2.min(ox2).saturating_sub(x),
            y2.min(oy2).saturating_sub(y),
        ])
    }

    fn union(self, other: Self) -> Self {
        if self.empty() || other.empty() {
            return if self.empty() { other } else { self };
        }
        let [x, y] = self.origin();
        let [x2, y2] = self.end();
        let [ox, oy] = other.origin();
        let [ox2, oy2] = other.end();
        let (x, y) = (x.min(ox), y.min(oy));
        Self([x, y, x2.max(ox2) - x, y2.max(oy2) - y])
    }

    pub fn padded(self, pad: u32, extent: [u32; 2]) -> Self {
        let [x, y] = self.origin().map(|start| start.saturating_sub(pad));
        let [x2, y2] = self.end();
        Self([
            x,
            y,
            x2.saturating_add(pad).min(extent[0]) - x,
            y2.saturating_add(pad).min(extent[1]) - y,
        ])
    }

    pub fn logical(self, scale: f32) -> Rect {
        let [x, y, width, height] = self.0.map(|value| value as f32 / scale);
        Rect::new(x, y, width, height)
    }
}

#[derive(Clone, Copy)]
struct Clip {
    hard: u32,
    head: u32,
    pixels: Pixels,
}

#[derive(Clone, Copy)]
struct Layer {
    target: FretResourceRef,
    depths: [usize; 2],
    hint: Pixels,
    painted: Pixels,
    opacity: f32,
    matrix: u32,
}

/// Reusable storage for a packet. Every successful preparation emits a self-contained frame.
pub struct PacketBuilder {
    pub(super) atlas: Atlas,
    pub(super) text: TextRaster,
    transients: Buffer<FretTransientDesc>,
    passes: Buffer<FretPassDesc>,
    commands: Buffer<FretRenderCmd>,
    instances: Buffer<Word>,
    auxiliary: Buffer<Word>,
    material: Buffer<u8>,
    transforms: Buffer<(Affine2d, fret_render::SnapMode)>,
    clips: Buffer<Clip>,
    layers: Buffer<Layer>,
    pub(super) extent: [u32; 2],
    pub(super) scale: f32,
    atlas_scope: Option<FontScope>,
    atlas_scale_bits: u32,
    slot_seen: bool,
}

impl Default for PacketBuilder {
    fn default() -> Self {
        Self::new(Allocator::default())
    }
}

impl fmt::Debug for PacketBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PacketBuilder")
            .finish_non_exhaustive()
    }
}

impl PacketBuilder {
    pub(crate) fn new(allocator: Allocator) -> Self {
        Self {
            atlas: Atlas::new(allocator),
            text: TextRaster::default(),
            transients: Buffer::new(allocator),
            passes: Buffer::new(allocator),
            commands: Buffer::new(allocator),
            instances: Buffer::new(allocator),
            auxiliary: Buffer::new(allocator),
            material: Buffer::new(allocator),
            transforms: Buffer::new(allocator),
            clips: Buffer::new(allocator),
            layers: Buffer::new(allocator),
            extent: [0; 2],
            scale: 1.0,
            atlas_scope: None,
            atlas_scale_bits: 1.0_f32.to_bits(),
            slot_seen: false,
        }
    }

    /// Resets the persistent glyph/icon atlas so subsequent frames re-rasterize from scratch.
    pub fn reset_atlas(&mut self) {
        self.atlas.reset();
        self.atlas_scope = None;
    }

    /// Borrows the ordered pass descriptors after a successful `prepare`.
    pub fn passes(&self) -> &[FretPassDesc] {
        &self.passes
    }

    /// Borrows the draw commands after a successful `prepare`.
    pub fn commands(&self) -> &[FretRenderCmd] {
        &self.commands
    }

    /// Borrows the packed instance and auxiliary words after a successful `prepare`.
    pub fn instance_words(&self) -> &[[u32; 4]] {
        &self.instances
    }

    /// Builds a screen-space packet at the supplied logical size and physical pixels per unit.
    /// Any call invalidates the preceding packet. Read the result while this builder is alive and
    /// before calling a mutating method again.
    pub fn prepare(
        &mut self,
        list: &DrawList,
        fonts: &dyn FontResolver,
        viewport: [f32; 2],
        scale: f32,
    ) -> FretResult<FretRenderPacket> {
        let extent = viewport_extent(viewport, scale)?;
        let scope = list.font_scope();
        let scale_bits = scale.to_bits();
        let mut reset_this_frame = false;
        if (self.atlas_scope.is_some() && self.atlas_scope != Some(scope))
            || (self.atlas.has_entries() && self.atlas_scale_bits != scale_bits)
        {
            self.atlas.reset();
            reset_this_frame = true;
        }
        self.atlas_scope = Some(scope);
        self.atlas_scale_bits = scale_bits;

        let auxiliary = loop {
            self.clear_frame();
            self.extent = extent;
            self.scale = scale;
            let result = self.prepare_commands_and_commit(list, fonts);
            match result {
                Ok(auxiliary) => break auxiliary,
                Err(FRET_ERR_CAPACITY) if self.atlas.overflowed() && !reset_this_frame => {
                    self.atlas.reset();
                    reset_this_frame = true;
                }
                Err(error) => {
                    if self.atlas.was_mutated_this_frame() {
                        self.atlas.reset();
                    }
                    return Err(error);
                }
            }
        };
        // SAFETY: Words are arrays of initialized u32s with no padding. The byte view borrows
        // the same allocation and is valid for exactly as long as its original slice.
        let ssbo = unsafe {
            slice::from_raw_parts(
                self.instances.as_ptr().cast::<u8>(),
                size_of_val(&*self.instances),
            )
        };
        Ok(FretRenderPacket {
            atlas_ops: slice_ptr(&self.atlas.ops),
            atlas_op_count: self.atlas.ops.len(),
            transients: slice_ptr(&self.transients),
            transient_count: self.transients.len(),
            passes: slice_ptr(&self.passes),
            pass_count: self.passes.len(),
            instance_ssbo: FretBytes::of(ssbo),
            commands: slice_ptr(&self.commands),
            command_count: self.commands.len(),
            atlas_staging: FretBytes::of(&self.atlas.staging),
            material_payloads: FretBytes::of(&self.material),
            auxiliary,
            target_extent: self.extent,
            scale,
            reserved: 0,
        })
    }

    fn prepare_commands_and_commit(
        &mut self,
        list: &DrawList,
        fonts: &dyn FontResolver,
    ) -> FretResult<FretRange32> {
        for command in list.commands() {
            self.command(list, fonts, command)?;
        }
        if !(self.layers.is_empty() && self.clips.is_empty() && self.transforms.is_empty()) {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let auxiliary =
            FretRange32::new(size_of_val(&*self.instances), size_of_val(&*self.auxiliary))?;
        self.instances.extend_from_slice(&self.auxiliary)?;
        // Commit persistent atlas uploads as the final fallible step so an earlier OOM or
        // validation error cannot retire dirty shelves without emitting a frame.
        self.atlas.finish()?;
        Ok(auxiliary)
    }

    fn clear_frame(&mut self) {
        self.atlas.begin_frame();
        self.transients.clear();
        self.passes.clear();
        self.commands.clear();
        self.instances.clear();
        self.auxiliary.clear();
        self.material.clear();
        self.transforms.clear();
        self.clips.clear();
        self.layers.clear();
        self.slot_seen = false;
    }

    fn command(
        &mut self,
        list: &DrawList,
        fonts: &dyn FontResolver,
        command: &DrawCmd,
    ) -> FretResult<()> {
        let resolved = list.resolve_cmd(command).ok_or(FRET_ERR_INVALID_ARGUMENT)?;
        match *command {
            DrawCmd::SdfQuad {
                bounds,
                fill,
                border_width,
                paint: _,
                opacity,
            } => self.quad(bounds, fill, border_width, resolved, opacity),
            DrawCmd::Sprite {
                bounds,
                texture,
                uv,
                tint,
                paint: _,
            }
            | DrawCmd::ExternalTexture {
                bounds,
                texture,
                uv,
                tint,
                paint: _,
            } => {
                let sprite = matches!(command, DrawCmd::Sprite { .. });
                self.texture(bounds, texture, uv, tint, resolved, sprite)
            }
            DrawCmd::GlyphRun {
                source,
                color,
                offset,
                stroke_width,
                flags,
                gradient: None,
            } => self.glyph_run(list, fonts, source, color, offset, stroke_width, flags),
            DrawCmd::PushClip(shape) => self.push_clip(list, shape),
            DrawCmd::PopClip => {
                if self.clips.len() <= self.layers.last().map_or(0, |layer| layer.depths[0]) {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                self.clips.truncate(self.clips.len() - 1);
                Ok(())
            }
            DrawCmd::PushTransform(id) => {
                let local =
                    screen_transform(*list.transform(id).ok_or(FRET_ERR_INVALID_ARGUMENT)?)?;
                let world = self.transform().compose(local);
                finite(world.to_cols_array())?;
                self.transforms
                    .push((world, self.snap_mode().inherit(resolved.snap)))
            }
            DrawCmd::PopTransform => {
                if self.transforms.len() <= self.layers.last().map_or(0, |layer| layer.depths[1]) {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                self.transforms.truncate(self.transforms.len() - 1);
                Ok(())
            }
            DrawCmd::PushLayer {
                opacity,
                blend_mode,
                bounds,
                effect,
            } => {
                let effect = effect
                    .map(|id| list.layer_effect(id).ok_or(FRET_ERR_INVALID_ARGUMENT))
                    .transpose()?;
                if blend_mode != BlendMode::SrcOver
                    || effect.is_some_and(|effect| effect.is_spatial())
                {
                    return Err(FRET_ERR_UNSUPPORTED);
                }
                let matrix = if let Some(matrix) = effect.and_then(|effect| effect.color_matrix) {
                    let mut record = [[0; 4]; 5];
                    for (i, row) in matrix.rows.into_iter().enumerate() {
                        let [r, g, b, a, bias] = finite(row)?;
                        record[i] = [r, g, b, a].map(f32::to_bits);
                        record[4][i] = bias.to_bits();
                    }
                    self.add_aux(&record)?
                } else {
                    FRET_NO_AUX
                };
                self.push_layer(bounds, opacity, matrix)
            }
            DrawCmd::PopLayer => self.pop_layer(),
            DrawCmd::BackdropBlur {
                bounds,
                corners,
                radius,
                opacity,
                saturation,
            } => self.backdrop(bounds, corners, radius, opacity, saturation),
            DrawCmd::CustomMaterial {
                bounds,
                material,
                payload,
                opacity,
                vertex_count,
            } => {
                let payload = list
                    .material_payload(payload)
                    .ok_or(FRET_ERR_INVALID_ARGUMENT)?;
                let mut instance = self.local_instance(bounds, FRET_INSTANCE_CUSTOM_MATERIAL)?;
                instance.params[0] = unit_opacity(opacity);
                let scissor = self.visible(bounds, 0)?;
                if scissor.empty() || vertex_count == 0 {
                    return Ok(());
                }
                let range = FretRange32::new(self.material.len(), payload.len())?;
                self.material.extend_from_slice(payload)?;
                self.draw(
                    self.target(),
                    instance,
                    scissor,
                    FretRenderCmd {
                        kind: FRET_CMD_CUSTOM_MATERIAL,
                        id: material.0,
                        vertex_count,
                        payload: range,
                        ..FretRenderCmd::default()
                    },
                )
            }
            DrawCmd::RenderSlot { id, bounds } => {
                if !self.layers.is_empty() {
                    return Err(FRET_ERR_UNSUPPORTED);
                }
                let scissor = self.visible(bounds, 0)?;
                if scissor.empty() {
                    return Ok(());
                }
                self.slot_seen = true;
                let instance = self.local_instance(bounds, FRET_INSTANCE_HOST_RENDER_SLOT)?;
                self.draw(
                    FretResourceRef::TARGET,
                    instance,
                    scissor,
                    FretRenderCmd {
                        kind: FRET_CMD_HOST_RENDER_SLOT,
                        id,
                        ..FretRenderCmd::default()
                    },
                )
            }
            _ => Err(FRET_ERR_UNSUPPORTED),
        }
    }

    pub(super) fn transform(&self) -> Affine2d {
        self.transforms.last().map_or(Affine2d::IDENTITY, |v| v.0)
    }

    pub(super) fn snap_mode(&self) -> fret_render::SnapMode {
        self.transforms
            .last()
            .map_or(fret_render::SnapMode::Pixel, |v| v.1)
    }
    pub(super) fn hard_clip(&self) -> u32 {
        self.clip().hard
    }
    pub(super) fn snap(&self) -> Option<PixelSnap> {
        if self.snap_mode() == fret_render::SnapMode::Preserve {
            return None;
        }
        PixelSnap::new(self.scale, self.transform())
    }

    fn clip(&self) -> Clip {
        self.clips.last().copied().unwrap_or_else(|| Clip {
            hard: FRET_NO_AUX,
            head: FRET_NO_AUX,
            pixels: self.full_target(),
        })
    }

    pub(super) fn clip_is_empty(&self) -> bool {
        self.clip().pixels.empty()
    }

    fn full_target(&self) -> Pixels {
        Pixels([0, 0, self.extent[0], self.extent[1]])
    }

    fn cover(&self, bounds: Rect, pad: u32) -> FretResult<Pixels> {
        rect_array(bounds)?;
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return Ok(Pixels::default());
        }
        let scale = f64::from(self.scale);
        let pad = f64::from(pad);
        let [x, y, width, height] =
            [bounds.x, bounds.y, bounds.width, bounds.height].map(f64::from);
        let extent = self.extent.map(f64::from);
        let left = (x * scale - pad).floor().clamp(0.0, extent[0]) as u32;
        let top = (y * scale - pad).floor().clamp(0.0, extent[1]) as u32;
        let right = ((x + width) * scale + pad).ceil().clamp(0.0, extent[0]) as u32;
        let bottom = ((y + height) * scale + pad).ceil().clamp(0.0, extent[1]) as u32;
        Ok(Pixels([left, top, right - left, bottom - top]))
    }

    pub(super) fn visible(&self, bounds: Rect, pad: u32) -> FretResult<Pixels> {
        Ok(self
            .visible_on_surface(bounds, pad)?
            .intersection(self.clip().pixels))
    }

    pub(super) fn visible_on_surface(&self, bounds: Rect, pad: u32) -> FretResult<Pixels> {
        rect_array(bounds)?;
        let transform = self.transform();
        if bounds.width <= 0.0 || bounds.height <= 0.0 || transform.inverse(0.0).is_none() {
            return Ok(Pixels::default());
        }
        self.cover(transform.bounds(bounds), pad)
    }

    fn push_clip(&mut self, list: &DrawList, shape: ClipShape) -> FretResult<()> {
        let Clip {
            mut head,
            mut hard,
            pixels,
        } = self.clip();
        let contour = list
            .resolve_clip(shape, self.snap())
            .ok_or(FRET_ERR_INVALID_ARGUMENT)?;
        let transform = self.transform();
        if pixels.empty() || contour.is_empty() || transform.inverse(0.0).is_none() {
            return self.clips.push(Clip {
                hard,
                head,
                pixels: Pixels::default(),
            });
        }
        let coarse = self.cover(contour.coarse_bounds(transform), 1)?;
        if let Some(outer) = contour.outer_boundary() {
            head = self.clip_record(outer, transform, head)?;
        }
        let shared = hard == head;
        let head = self.clip_record(contour, transform, head)?;
        if contour.hard {
            hard = if shared {
                head
            } else {
                self.clip_record(contour, transform, hard)?
            };
        }
        self.clips.push(Clip {
            hard,
            head,
            pixels: pixels.intersection(coarse),
        })
    }

    fn clip_record(
        &mut self,
        contour: ClipContour<'_>,
        transform: Affine2d,
        parent: u32,
    ) -> FretResult<u32> {
        if contour.corner_smoothing > 0.0 && contour.radii != [0.0; 4] {
            return Err(FRET_ERR_UNSUPPORTED);
        }
        let [a, b, c, d, x, y] = transform
            .inverse(0.0)
            .ok_or(FRET_ERR_INVALID_ARGUMENT)?
            .to_cols_array();
        let [clip_x, clip_y] = contour.axes.map(u32::from);
        let planes = contour
            .polygon()
            .map_or(&[][..], |polygon| polygon.planes());
        let head = self.add_aux(&[
            [a, c, x, 0.0].map(f32::to_bits),
            [b, d, y, 0.0].map(f32::to_bits),
            rect_array(contour.bounds)?.map(f32::to_bits),
            contour.radii.map(f32::to_bits),
            [
                parent,
                clip_x
                    | (clip_y << 1)
                    | (u32::from(contour.is_elliptical()) << 2)
                    | (u32::from(contour.hard) << 3),
                contour.insets[0],
                contour.insets[1],
            ],
            [planes.len() as u32, 0, 0, 0],
        ])?;
        for &[nx, ny, bias] in planes {
            self.add_aux(&[[nx, ny, bias, 0.0].map(f32::to_bits)])?;
        }
        Ok(head)
    }

    pub(super) fn add_aux(&mut self, words: &[Word]) -> FretResult<u32> {
        let first = FretRange32::new(self.auxiliary.len(), words.len())?.start;
        self.auxiliary.extend_from_slice(words)?;
        Ok(first)
    }

    pub(super) fn local_instance(&self, bounds: Rect, kind: u32) -> FretResult<FretGpuInstance> {
        let mut instance = screen_instance(bounds, kind)?;
        let [a, b, c, d, x, y] = self.transform().to_cols_array();
        instance.transform_x = [a, c, x, 0.0];
        instance.transform_y = [b, d, y, 0.0];
        instance.refs[1] = self.clip().head;
        Ok(instance)
    }

    pub(super) fn aa_pad(&self) -> [f32; 2] {
        self.transform().inverse(0.0).map_or([0.0; 2], |inverse| {
            let [a, b, c, d, _, _] = inverse.to_cols_array();
            [a.abs() + c.abs(), b.abs() + d.abs()].map(|value| value / self.scale)
        })
    }

    pub(super) fn target(&self) -> FretResourceRef {
        self.layers
            .last()
            .map_or(FretResourceRef::TARGET, |layer| layer.target)
    }

    fn push_layer(&mut self, bounds: Rect, opacity: f32, matrix: u32) -> FretResult<()> {
        let hint = self.visible(bounds, 0)?;
        let target = self.transient(FRET_FORMAT_RGBA16_FLOAT, self.full_target())?;
        self.graphics(target)?;
        self.layers.push(Layer {
            target,
            depths: [self.clips.len(), self.transforms.len()],
            hint,
            painted: Pixels::default(),
            opacity: unit_opacity(opacity),
            matrix,
        })
    }

    fn pop_layer(&mut self) -> FretResult<()> {
        let layer = *self.layers.last().ok_or(FRET_ERR_INVALID_ARGUMENT)?;
        if layer.depths != [self.clips.len(), self.transforms.len()] {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        self.layers.truncate(self.layers.len() - 1);
        let crop = if layer.painted.empty() || layer.opacity == 0.0 {
            Pixels([0, 0, 1, 1])
        } else {
            layer.painted.union(layer.hint)
        };
        let desc = &mut self.transients[layer.target.id as usize];
        desc.origin = crop.origin();
        desc.extent = crop.extent();
        if layer.painted.empty() || layer.opacity == 0.0 {
            return Ok(());
        }
        let mut instance = screen_instance(crop.logical(self.scale), FRET_INSTANCE_LAYER)?;
        instance.color = [1.0, 1.0, 1.0, layer.opacity];
        instance.refs[1] = self.clip().head;
        instance.refs[2] = layer.matrix;
        self.draw(
            self.target(),
            instance,
            crop,
            FretRenderCmd {
                kind: FRET_CMD_DRAW,
                source: layer.target,
                vertex_count: 4,
                ..FretRenderCmd::default()
            },
        )
    }

    pub(super) fn can_capture_root(&self) -> bool {
        self.layers.is_empty() && !self.slot_seen
    }

    pub(super) fn transient(&mut self, format: u32, pixels: Pixels) -> FretResult<FretResourceRef> {
        let id = FretRange32::new(self.transients.len(), 1)?.start;
        self.transients.push(FretTransientDesc {
            format,
            origin: pixels.origin(),
            extent: pixels.extent(),
            first_pass_idx: u32::MAX,
            ..FretTransientDesc::default()
        })?;
        Ok(FretResourceRef {
            kind: FRET_RESOURCE_TRANSIENT,
            id,
        })
    }

    fn use_texture(&mut self, resource: FretResourceRef, pass: u32, usage: u32) {
        if resource.kind == FRET_RESOURCE_TRANSIENT {
            let entry = &mut self.transients[resource.id as usize];
            entry.first_pass_idx = entry.first_pass_idx.min(pass);
            entry.last_pass_idx = pass;
            entry.usage |= usage;
        }
    }

    fn graphics(&mut self, target: FretResourceRef) -> FretResult<u32> {
        if self
            .passes
            .last()
            .is_some_and(|pass| pass.kind == FRET_PASS_GRAPHICS && pass.target == target)
        {
            return Ok((self.passes.len() - 1) as u32);
        }
        let pass = FretRange32::new(self.passes.len(), 1)?.start;
        let clear = target.kind == FRET_RESOURCE_TRANSIENT
            && self.transients[target.id as usize].usage == 0;
        self.passes.push(FretPassDesc {
            kind: FRET_PASS_GRAPHICS,
            load: if clear {
                FRET_CLEAR_TRANSPARENT
            } else {
                FRET_LOAD
            },
            target,
            commands: FretRange32::new(self.commands.len(), 0)?,
            ..FretPassDesc::default()
        })?;
        self.use_texture(target, pass, FRET_USAGE_ATTACHMENT);
        Ok(pass)
    }

    pub(super) fn copy_root(
        &mut self,
        source_rect: Pixels,
        target: FretResourceRef,
    ) -> FretResult<()> {
        let pass = FretRange32::new(self.passes.len(), 1)?.start;
        self.passes.push(FretPassDesc {
            kind: FRET_PASS_COPY_RECT,
            target,
            copy_source: FretResourceRef::TARGET,
            copy_source_origin: source_rect.origin(),
            copy_extent: source_rect.extent(),
            ..FretPassDesc::default()
        })?;
        self.use_texture(target, pass, FRET_USAGE_COPY_DST);
        Ok(())
    }

    pub(super) fn draw(
        &mut self,
        target: FretResourceRef,
        instance: FretGpuInstance,
        scissor: Pixels,
        mut command: FretRenderCmd,
    ) -> FretResult<()> {
        let pass = self.graphics(target)?;
        self.use_texture(command.source, pass, FRET_USAGE_SAMPLED);
        self.use_texture(command.secondary_source, pass, FRET_USAGE_SAMPLED);
        let index = self.instances.len() / FRET_INSTANCE_WORDS as usize;
        command.instances = FretRange32::new(index, 1)?;
        command.scissor = scissor.0;
        self.instances.extend_from_slice(&instance.words())?;
        if let Some(layer) = self
            .layers
            .last_mut()
            .filter(|layer| layer.target == target)
        {
            layer.painted = layer.painted.union(scissor);
        }

        let commands = &mut self.passes[pass as usize].commands;
        if commands.count > 0 && command.kind == FRET_CMD_DRAW {
            let last = &mut self.commands[commands.start as usize + commands.count as usize - 1];
            if last.kind == FRET_CMD_DRAW
                && last.source == command.source
                && last.secondary_source == command.secondary_source
            {
                last.instances.count += 1;
                last.scissor = Pixels(last.scissor).union(scissor).0;
                return Ok(());
            }
        }
        FretRange32::new(self.commands.len(), 1)?;
        self.commands.push(command)?;
        commands.count += 1;
        Ok(())
    }
}

pub(super) fn screen_instance(bounds: Rect, kind: u32) -> FretResult<FretGpuInstance> {
    Ok(FretGpuInstance {
        bounds: rect_array(bounds)?,
        uv: [0.0, 0.0, 1.0, 1.0],
        transform_x: [1.0, 0.0, 0.0, 0.0],
        transform_y: [0.0, 1.0, 0.0, 0.0],
        refs: [kind, FRET_NO_AUX, FRET_NO_AUX, 0],
        ..FretGpuInstance::default()
    })
}

pub(super) fn rect_array(bounds: Rect) -> FretResult<[f32; 4]> {
    finite([bounds.x, bounds.y, bounds.width, bounds.height])
}

pub(super) fn finite<const N: usize>(values: [f32; N]) -> FretResult<[f32; N]> {
    values
        .into_iter()
        .all(f32::is_finite)
        .then_some(values)
        .ok_or(FRET_ERR_INVALID_ARGUMENT)
}

pub(super) fn unit_opacity(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn viewport_extent(viewport: [f32; 2], scale: f32) -> FretResult<[u32; 2]> {
    if !scale.is_finite() || scale <= 0.0 || !viewport.into_iter().all(|v| v.is_finite() && v > 0.0)
    {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    let extent = viewport.map(|v| (f64::from(v) * f64::from(scale)).ceil());
    if extent.into_iter().any(|edge| edge > f64::from(u32::MAX)) {
        return Err(FRET_ERR_CAPACITY);
    }
    // Inverse mapping is used for cropped attachments and antialiasing.
    finite(extent.map(|edge| edge as f32 / scale))?;
    Ok(extent.map(|edge| edge as u32))
}

fn screen_transform([x, y, z, t]: [[f32; 4]; 4]) -> FretResult<Affine2d> {
    if x[2..] != [0.0, 0.0]
        || y[2..] != [0.0, 0.0]
        || z != [0.0, 0.0, 1.0, 0.0]
        || t[2..] != [0.0, 1.0]
    {
        return Err(FRET_ERR_UNSUPPORTED);
    }
    Ok(Affine2d::from_cols(
        [x[0], x[1]],
        [y[0], y[1]],
        [t[0], t[1]],
    ))
}

fn slice_ptr<T>(values: &[T]) -> *const T {
    if values.is_empty() {
        ptr::null()
    } else {
        values.as_ptr()
    }
}

#[cfg(test)]
mod parity {
    use super::*;
    use fret_render::{
        BorderWidths, Color, Corners, GpuBgImagePayload, GpuGradientPayload, QuadPaint, SnapMode,
        font_resolver,
        test_support::{Case, SIZE},
    };
    #[test]
    fn inherited_preserve_keeps_fractional_translation_for_text() {
        use fret_render::{FontSource, GlyphKey, PositionedGlyph};
        use skrifa::{FontRef, MetadataProvider};
        let data = font_test_data::CBDT;
        let source = FontSource::new(data, 0, &[], false, None);
        let glyph = PositionedGlyph {
            key: GlyphKey {
                font_id: 0,
                glyph_id: FontRef::new(data)
                    .unwrap()
                    .charmap()
                    .map('😀')
                    .unwrap()
                    .to_u32()
                    .try_into()
                    .unwrap(),
                size_px_q4: 32 * 16,
            },
            x: 12.,
            y: 50.,
        };
        let mut list = DrawList::new();
        list.push_transform_with_snap(
            Affine2d::translation([0.25, 0.25]).matrix(),
            SnapMode::Preserve,
        );
        list.push_transform(Affine2d::IDENTITY.matrix());
        list.push_glyph_run(&[glyph], Color::WHITE);
        list.push(DrawCmd::PopTransform);
        list.push(DrawCmd::PopTransform);
        list.push_transform(Affine2d::translation([0.25, 0.25]).matrix());
        list.push_glyph_run(&[glyph], Color::WHITE);
        list.push(DrawCmd::PopTransform);
        let mut packet = PacketBuilder::default();
        packet
            .prepare(&list, &font_resolver(|_| Some(source)), [128.; 2], 1.)
            .unwrap();
        assert_eq!(
            f32::from_bits(packet.instances[0][1]) - f32::from_bits(packet.instances[8][1]),
            0.25
        );
    }

    #[test]
    fn unknown_paint_modes_fail_explicitly() {
        let mut packet = PacketBuilder::default();
        let bounds = Rect::new(0., 0., 16., 16.);
        let fonts = font_resolver(|_| None);
        for modes in [[4, 0, 0, 0], [0, 4, 0, 0], [0, 0, 2, 0], [0, 0, 0, 1]] {
            let mut list = DrawList::new();
            let index = list
                .paint_payloads_mut()
                .push_dynamic_bg_image(GpuBgImagePayload {
                    asset_id: 1,
                    modes_packed: u32::from_le_bytes(modes),
                    tint_rgba: [1.; 4],
                    ..Default::default()
                })
                .unwrap();
            assert!(list.push_bg_image(bounds, index, Corners::default(), 1., false));
            assert_eq!(
                packet.prepare(&list, &fonts, [32.; 2], 1.).err(),
                Some(FRET_ERR_UNSUPPORTED)
            );
        }
        let mut list = DrawList::new();
        let index = list
            .paint_payloads_mut()
            .push_dynamic_gradient(GpuGradientPayload {
                header_packed: u32::from_le_bytes([3, 2, 0, 0]),
                ..Default::default()
            })
            .unwrap();
        list.push_gradient_quad(
            bounds,
            index,
            BorderWidths::all(0.),
            1.,
            QuadPaint::default(),
        );
        assert_eq!(
            packet.prepare(&list, &fonts, [32.; 2], 1.).err(),
            Some(FRET_ERR_UNSUPPORTED)
        );
    }

    #[test]
    fn indexed_paint_preserves_cpu_geometry_sampling_and_clip_chains() {
        let scene = Case::IndexedPaints.build();
        fret_cpu::test_support::render_scene(&scene);
        let fonts = font_resolver(|_| None);
        let bounds = Rect::new(2.25, 2.25, 20., 20.);
        let mut packet = PacketBuilder::default();
        let frame = packet
            .prepare(scene.draw_list(), &fonts, SIZE.map(|edge| edge as f32), 1.)
            .unwrap();
        assert_eq!(frame.auxiliary.start, 6 * 8 * 16);
        assert_eq!(packet.instances.len(), 6 * 8 + packet.auxiliary.len());
        assert_eq!(f32::from_bits(packet.instances[0][0]), bounds.x);
        assert_eq!(packet.instances[6].map(f32::from_bits)[1..3], [2., -1.]);
        let [_, clip, paint, hard] = packet.instances[7];
        assert_ne!(clip, hard);
        assert_ne!(hard, FRET_NO_AUX);
        assert_eq!(packet.auxiliary[hard as usize + 4][1] & 8, 8);
        assert_eq!(f32::from_bits(packet.auxiliary[hard as usize + 2][0]), 1.25);
        assert_eq!(packet.auxiliary[paint as usize + 4], [4, 1, 2, 0]);
        assert_eq!(
            packet.auxiliary[paint as usize + 5].map(f32::from_bits),
            [1., 0., 0., 1.]
        );
        assert_eq!(
            packet.auxiliary[paint as usize + 9].map(f32::from_bits),
            [0., 1., 0., 1.]
        );
        assert_eq!(
            packet.instances[9].map(f32::from_bits),
            [0., 0.25, 0., 0.25]
        );
        assert_eq!(packet.instances[15][3], 128 | 64 | 5);
        assert_eq!(
            packet.auxiliary[packet.instances[15][2] as usize].map(f32::from_bits),
            [2., 1., 0., 0.]
        );
        for i in 0..4 {
            let word = 16 + i * 8;
            assert_eq!(f32::from_bits(packet.instances[word + 6][0]), i as f32);
            assert_eq!(packet.instances[word + 7][3], 64);
        }
    }

    #[test]
    fn background_and_indexed_oklab_use_distinct_packet_flags() {
        let mut packet = PacketBuilder::default();
        let fonts = font_resolver(|_| None);
        let scene = Case::MinifiedBackground.build();
        fret_cpu::test_support::render_scene(&scene);
        let size = SIZE.map(|edge| edge as f32);
        packet.prepare(scene.draw_list(), &fonts, size, 1.).unwrap();
        assert_eq!(packet.instances[7][3], 128);

        let scene = Case::OklabOverColor.build();
        packet.prepare(scene.draw_list(), &fonts, size, 1.).unwrap();
        let header = |instance: usize| {
            let record = packet.instances[instance * 8 + 7][2];
            packet.auxiliary[record as usize + 4]
        };
        assert_eq!(header(1), [0, 1, 2 | 2 << 16, 0]);
        assert_eq!(header(2), [0, 1, 2 | 2 << 16, 0]);
    }

    #[test]
    fn ssbo_oom_rolls_back_persistent_atlas_and_retry_stamps_reset_only_on_first_op() {
        use std::{
            alloc::{Layout, alloc, dealloc},
            cell::Cell,
            ffi::c_void,
            ptr,
        };

        use fret_render::{FontSource, GlyphKey, GlyphRunSource, PositionedGlyph};
        use skrifa::{FontRef, MetadataProvider};

        #[derive(Default)]
        struct CountingAlloc {
            allocs: Cell<usize>,
            fail_on: Cell<Option<usize>>,
        }

        unsafe extern "C" fn c_alloc(user: *mut c_void, size: usize, align: usize) -> *mut c_void {
            let state = unsafe { &*user.cast::<CountingAlloc>() };
            let next = state.allocs.get() + 1;
            state.allocs.set(next);
            if state.fail_on.get() == Some(next) {
                return ptr::null_mut();
            }
            unsafe { alloc(Layout::from_size_align(size, align).unwrap()).cast() }
        }
        unsafe extern "C" fn c_free(
            _user: *mut c_void,
            ptr: *mut c_void,
            size: usize,
            align: usize,
        ) {
            unsafe { dealloc(ptr.cast(), Layout::from_size_align(size, align).unwrap()) };
        }
        unsafe extern "C" fn c_realloc(
            user: *mut c_void,
            ptr: *mut c_void,
            old: usize,
            new: usize,
            align: usize,
        ) -> *mut c_void {
            let replacement = unsafe { c_alloc(user, new, align) };
            if !replacement.is_null() {
                unsafe {
                    ptr::copy_nonoverlapping(
                        ptr.cast::<u8>(),
                        replacement.cast::<u8>(),
                        old.min(new),
                    );
                    c_free(user, ptr, old, align);
                }
            }
            replacement
        }

        const FONT: &[u8] =
            include_bytes!("../../../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf");
        let face = FontRef::from_index(FONT, 0).unwrap();
        let source = FontSource::new(FONT, 0, &[], false, None);
        let glyph = |c, x| PositionedGlyph {
            key: GlyphKey {
                font_id: 1,
                glyph_id: face.charmap().map(c).unwrap().to_u32().try_into().unwrap(),
                size_px_q4: 20 * 16,
            },
            x,
            y: 24.0,
        };
        let mut list = DrawList::new();
        list.push(DrawCmd::PushClip(ClipShape::new(
            Rect::new(0.0, 0.0, 120.0, 60.0),
            Corners::all(4.0),
        )));
        list.push_glyph_run(&[glyph('A', 4.0)], Color::WHITE);
        let GlyphRunSource::Text { start, count } =
            list.append_glyphs_at(&[glyph('B', 24.0)], [0.0; 2])
        else {
            unreachable!()
        };
        list.push_glyph_pass(
            GlyphRunSource::PrivateText { start, count },
            Color::WHITE,
            [0.0; 2],
            0.0,
        );
        list.push(DrawCmd::PopClip);

        let probe = CountingAlloc::default();
        let probe_alloc = Allocator::new(crate::abi::FretAllocator {
            alloc_fn: Some(c_alloc),
            realloc_fn: Some(c_realloc),
            free_fn: Some(c_free),
            user_data: ptr::from_ref(&probe).cast_mut().cast(),
        })
        .unwrap();
        let mut probe_builder = PacketBuilder::new(probe_alloc);
        let ok_packet = probe_builder
            .prepare(&list, &font_resolver(|_| Some(source)), [120.0, 60.0], 1.0)
            .unwrap();
        assert_eq!(ok_packet.atlas_op_count, 2);
        let total_allocs = probe.allocs.get();
        drop(probe_builder);

        for fail_at in 1..=total_allocs {
            let state = CountingAlloc {
                allocs: Cell::new(0),
                fail_on: Cell::new(Some(fail_at)),
            };
            let allocator = Allocator::new(crate::abi::FretAllocator {
                alloc_fn: Some(c_alloc),
                realloc_fn: Some(c_realloc),
                free_fn: Some(c_free),
                user_data: ptr::from_ref(&state).cast_mut().cast(),
            })
            .unwrap();
            let mut builder = PacketBuilder::new(allocator);
            assert_eq!(
                builder
                    .prepare(&list, &font_resolver(|_| Some(source)), [120.0, 60.0], 1.0)
                    .unwrap_err(),
                crate::abi::FRET_ERR_OUT_OF_MEMORY,
                "expected OOM at allocation {fail_at}/{total_allocs}"
            );
            state.fail_on.set(None);
            let retry = builder
                .prepare(&list, &font_resolver(|_| Some(source)), [120.0, 60.0], 1.0)
                .unwrap();
            assert_eq!(
                retry.atlas_op_count, 2,
                "retry after OOM at {fail_at} must upload both shelves"
            );
            // SAFETY: retry borrows builder storage until the next prepare call.
            let ops = unsafe { slice::from_raw_parts(retry.atlas_ops, retry.atlas_op_count) };
            assert_eq!(ops[1].flags & FRET_ATLAS_RESET, 0);
            let steady = builder
                .prepare(&list, &font_resolver(|_| Some(source)), [120.0, 60.0], 1.0)
                .unwrap();
            assert_eq!(steady.atlas_op_count, 0);
            drop(builder);
        }
    }
}
