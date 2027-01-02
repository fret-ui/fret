//! Compares the visible paint emitted by this extraction with the previous frame.

use std::{
    collections::{VecDeque, hash_map::Entry},
    hash::{DefaultHasher, Hash, Hasher},
};

use fret_render::{
    Affine2d, ClipContour, ClipShape, DamageRegion, DrawCmd, DrawList, FontResolver, FontScope,
    GlyphRunSource, PixelSnap, Rect, SnapMode,
};
use rustc_hash::FxHashMap;

use crate::{NodeId, TreeId, spatial::TransformSpace, text::TextLayoutCache};

use super::{FullDamageReason, PaintDamagePath, quad_outsets};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum PaintKey {
    Node(NodeId),
    Preview { anchor: NodeId, node: NodeId },
    Outline(NodeId),
    Overlay(NodeId),
    Scrim(NodeId),
    Backdrop(NodeId),
}

impl PaintKey {
    pub(super) fn node(node: NodeId, preview: Option<NodeId>) -> Self {
        match preview {
            Some(anchor) => Self::Preview { anchor, node },
            None => Self::Node(node),
        }
    }
}

const MAX_FORGOTTEN_SURFACES: usize = 64;

#[derive(Debug)]
pub(super) struct PaintDamage {
    surfaces: FxHashMap<(TreeId, NodeId), Snapshot>,
    forgotten: VecDeque<(TreeId, NodeId)>,
    marks: Vec<(usize, PaintKey)>,
    scan: CommandScan,
    previous_indices: FxHashMap<RecordKey, Option<usize>>,
    region: DamageRegion,
}

impl Default for PaintDamage {
    fn default() -> Self {
        Self {
            surfaces: FxHashMap::default(),
            forgotten: VecDeque::new(),
            marks: Vec::new(),
            scan: CommandScan::default(),
            previous_indices: FxHashMap::default(),
            region: DamageRegion::FULL,
        }
    }
}

impl PaintDamage {
    pub(super) fn has_visible_snapshot(&self, key: (TreeId, NodeId)) -> bool {
        self.surfaces.contains_key(&key)
    }

    pub(super) fn scroll_frame(
        &mut self,
        key: (TreeId, NodeId),
        reason: Option<super::ScrollPaintFallback>,
        moved: bool,
        clip: Option<Rect>,
    ) -> PaintDamagePath {
        // A visible snapshot predating live transform updates cannot be used to
        // compare individual records when the caller returns to ordinary paint.
        if let Some(reason) = reason {
            self.surfaces.remove(&key);
            self.insert_forgotten(key);
            self.region = DamageRegion::FULL;
            return PaintDamagePath::Full(match reason {
                super::ScrollPaintFallback::ScaleOrSurfaceChanged => FullDamageReason::ScaleChanged,
                super::ScrollPaintFallback::FirstExtraction => FullDamageReason::FirstFrame,
                _ => FullDamageReason::UnboundedOrScanFallback,
            });
        }
        self.region = DamageRegion::EMPTY;
        if moved && let Some(clip) = clip {
            self.region.add(clip);
        }
        PaintDamagePath::Incremental
    }

    pub(super) fn region(&self) -> DamageRegion {
        self.region
    }

    /// Labels the commands just emitted by the existing paint walk.
    pub(super) fn mark(&mut self, key: PaintKey, list: &DrawList) {
        self.mark_at(key, list.commands().len());
    }

    pub(super) fn mark_at(&mut self, key: PaintKey, end: usize) {
        if end != self.marks.last().map_or(0, |&(end, _)| end) {
            self.marks.push((end, key));
        }
    }

    pub(super) fn mark_count(&self) -> usize {
        self.marks.len()
    }

    pub(super) fn marks_from(&self, start: usize) -> &[(usize, PaintKey)] {
        &self.marks[start..]
    }

    fn insert_forgotten(&mut self, key: (TreeId, NodeId)) {
        if self.forgotten.contains(&key) {
            return;
        }
        if self.forgotten.len() >= MAX_FORGOTTEN_SURFACES {
            self.forgotten.pop_front();
        }
        self.forgotten.push_back(key);
    }

    fn take_forgotten(&mut self, key: (TreeId, NodeId)) -> bool {
        if let Some(index) = self.forgotten.iter().position(|&entry| entry == key) {
            self.forgotten.remove(index);
            true
        } else {
            false
        }
    }

    pub(super) fn remove_surface(&mut self, key: (TreeId, NodeId)) -> PaintDamagePath {
        self.region = DamageRegion::EMPTY;
        if let Some(previous) = self.surfaces.remove(&key) {
            let _ = self.take_forgotten(key);
            for record in previous.records {
                record.bounds.add_to(&mut self.region);
            }
        } else if self.take_forgotten(key) {
            // Another surface's extraction pruned this retired root before its own removal extract.
            self.region = DamageRegion::FULL;
            return PaintDamagePath::Full(FullDamageReason::SurfaceForgotten);
        }
        self.path(None)
    }

    pub(super) fn forget_surface(&mut self, key: (TreeId, NodeId)) {
        if self.surfaces.remove(&key).is_some() {
            self.insert_forgotten(key);
        }
    }

    pub(super) fn retain_surfaces(&mut self, keep: impl Fn((TreeId, NodeId)) -> bool) {
        let mut evicted = smallvec::SmallVec::<[(TreeId, NodeId); 8]>::new();
        self.surfaces.retain(|&key, _| {
            let retained = keep(key);
            if !retained {
                evicted.push(key);
            }
            retained
        });
        for key in evicted {
            self.insert_forgotten(key);
        }
    }

    pub(super) fn prune_dead_trees(&mut self, keep_tree: impl Fn(TreeId) -> bool) {
        self.surfaces.retain(|&(tree_id, _), _| keep_tree(tree_id));
        self.forgotten.retain(|&(tree_id, _)| keep_tree(tree_id));
    }

    #[cfg(test)]
    pub(super) fn forgotten_len(&self) -> usize {
        self.forgotten.len()
    }

    pub(super) fn finish(
        &mut self,
        key: (TreeId, NodeId),
        list: &DrawList,
        text: &TextLayoutCache,
        scale: f32,
    ) -> PaintDamagePath {
        let commands = Commands { list, text, scale };
        if !self.scan.collect(&commands, &mut self.marks) {
            self.surfaces.remove(&key);
            self.region = DamageRegion::FULL;
            return PaintDamagePath::Full(FullDamageReason::UnboundedOrScanFallback);
        }

        self.region = DamageRegion::EMPTY;
        let forgotten = self.take_forgotten(key);
        let mut reason = None;
        let previous = match self.surfaces.entry(key) {
            Entry::Vacant(slot) => {
                self.region = DamageRegion::FULL;
                reason = Some(if forgotten {
                    FullDamageReason::SurfaceForgotten
                } else {
                    FullDamageReason::FirstFrame
                });
                slot.insert(Snapshot::default())
            }
            Entry::Occupied(slot) => slot.into_mut(),
        };
        if reason.is_none() && previous.scale != scale.to_bits() {
            self.region = DamageRegion::FULL;
            reason = Some(FullDamageReason::ScaleChanged);
        }
        if !self.region.is_full() {
            self.region = compare(
                &previous.records,
                &self.scan.records,
                &mut self.previous_indices,
            );
            for blur in &self.scan.blurs {
                if self.region.is_full() {
                    break;
                }
                if self
                    .region
                    .iter()
                    .any(|rect| !blur.sample.intersect(Footprint::rect(rect)).is_empty())
                {
                    blur.output.add_to(&mut self.region);
                }
            }
        }
        previous.scale = scale.to_bits();
        std::mem::swap(&mut previous.records, &mut self.scan.records);
        self.path(reason)
    }

    fn path(&self, reason: Option<FullDamageReason>) -> PaintDamagePath {
        if self.region.is_full() {
            PaintDamagePath::Full(reason.unwrap_or(FullDamageReason::UnboundedOrScanFallback))
        } else {
            PaintDamagePath::Incremental
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn verification_baseline(&self, key: (TreeId, NodeId)) -> Self {
        let mut copy = Self::default();
        if let Some(snapshot) = self.surfaces.get(&key) {
            copy.surfaces.insert(key, snapshot.clone());
        }
        if self.forgotten.contains(&key) {
            copy.insert_forgotten(key);
        }
        copy
    }
}

impl super::PaintCache {
    /// Borrows the conservative surface-space footprints of the last tracked
    /// extraction. Each node can contribute several paint records. An individual
    /// `None` footprint is unbounded. The outer `None` means no valid snapshot.
    /// Enable damage tracking before extraction to make these records available.
    pub fn inspect_paint_bounds(
        &self,
        tree: TreeId,
        root: NodeId,
    ) -> Option<impl Iterator<Item = (NodeId, Option<Rect>)> + '_> {
        let snapshot = self.damage.as_ref()?.surfaces.get(&(tree, root))?;
        Some(snapshot.records.iter().map(|record| {
            let (RecordKey::Paint(key, _) | RecordKey::Layer(key, _)) = record.key;
            let node = match key {
                PaintKey::Node(node)
                | PaintKey::Preview { node, .. }
                | PaintKey::Outline(node)
                | PaintKey::Overlay(node)
                | PaintKey::Scrim(node)
                | PaintKey::Backdrop(node) => node,
            };
            let bounds = match record.bounds {
                Footprint::Rect(rect) => Some(rect),
                Footprint::Unbounded => None,
                Footprint::Empty => Some(Rect::default()),
            };
            (node, bounds)
        }))
    }
}

#[derive(Debug, Default, Clone)]
struct Snapshot {
    scale: u32,
    records: Vec<PaintRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RecordKey {
    Paint(PaintKey, usize),
    Layer(PaintKey, usize),
}

#[derive(Debug, Clone)]
struct PaintRecord {
    key: RecordKey,
    fingerprint: u64,
    bounds: Footprint,
}

impl PaintRecord {
    fn add_changes(&self, old: &Self, reordered: bool, damage: &mut DamageRegion) {
        if reordered || old.fingerprint != self.fingerprint || old.bounds != self.bounds {
            old.bounds.add_to(damage);
            if self.bounds != old.bounds {
                self.bounds.add_to(damage);
            }
        }
    }
}

fn compare(
    previous: &[PaintRecord],
    current: &[PaintRecord],
    indices: &mut FxHashMap<RecordKey, Option<usize>>,
) -> DamageRegion {
    let mut damage = DamageRegion::EMPTY;
    // Recoloring and moving nodes usually leave the paint order intact.
    for (index, (old, record)) in previous.iter().zip(current).enumerate() {
        if old.key != record.key {
            compare_reordered(&previous[index..], &current[index..], indices, &mut damage);
            return damage;
        }
        record.add_changes(old, false, &mut damage);
    }
    let shared = previous.len().min(current.len());
    for record in previous[shared..].iter().chain(&current[shared..]) {
        record.bounds.add_to(&mut damage);
    }
    damage
}

fn compare_reordered(
    previous: &[PaintRecord],
    current: &[PaintRecord],
    indices: &mut FxHashMap<RecordKey, Option<usize>>,
    damage: &mut DamageRegion,
) {
    indices.clear();
    indices.extend(
        previous
            .iter()
            .enumerate()
            .map(|(i, record)| (record.key, Some(i))),
    );
    let mut unseen = previous.len();
    let mut furthest = 0;
    for record in current {
        let Some(index) = indices.get_mut(&record.key).and_then(Option::take) else {
            record.bounds.add_to(damage);
            continue;
        };
        unseen -= 1;
        // Additions and removals shift absolute indices. A relative-order inversion
        // can only change pixels covered by the draw that crosses the earlier one.
        record.add_changes(&previous[index], index < furthest, damage);
        furthest = furthest.max(index);
    }
    if unseen != 0 {
        for record in previous
            .iter()
            .filter(|record| indices[&record.key].is_some())
        {
            record.bounds.add_to(damage);
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum Footprint {
    #[default]
    Empty,
    Rect(Rect),
    Unbounded,
}

impl Footprint {
    fn rect(rect: Rect) -> Self {
        if [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height]
            .into_iter()
            .any(|edge| !edge.is_finite())
        {
            return Self::Unbounded;
        }
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return Self::Empty;
        }
        Self::Rect(rect)
    }

    fn is_empty(self) -> bool {
        self == Self::Empty
    }

    fn expand(self, pad: f32) -> Self {
        match self {
            Self::Rect(rect) => Self::rect(rect.outset(Default::default(), pad)),
            other => other,
        }
    }

    fn intersect(self, other: Self) -> Self {
        match (self, other) {
            (Self::Empty, _) | (_, Self::Empty) => Self::Empty,
            (Self::Unbounded, other) | (other, Self::Unbounded) => other,
            (Self::Rect(a), Self::Rect(b)) => a.intersection(b).map_or(Self::Empty, Self::Rect),
        }
    }

    fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unbounded, _) | (_, Self::Unbounded) => Self::Unbounded,
            (Self::Empty, other) | (other, Self::Empty) => other,
            (Self::Rect(a), Self::Rect(b)) => {
                a.bounding_union(b).map_or(Self::Unbounded, Self::rect)
            }
        }
    }

    fn add_to(self, region: &mut DamageRegion) {
        match self {
            Self::Empty => {}
            Self::Rect(rect) => region.add(rect),
            Self::Unbounded => *region = DamageRegion::FULL,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Transform {
    world: TransformSpace,
    fingerprint: u64,
    snap: SnapMode,
}

impl Transform {
    const ROOT: Self = Self {
        world: TransformSpace::IDENTITY,
        fingerprint: 0,
        snap: SnapMode::Pixel,
    };

    fn push(self, matrix: [[f32; 4]; 4], fingerprint: u64, snap: SnapMode) -> Self {
        let [x, y, z, t] = matrix;
        let local = if [x[2], x[3], y[2], y[3], t[2], t[3]] == [0.0, 0.0, 0.0, 0.0, 0.0, 1.0]
            && z == [0.0, 0.0, 1.0, 0.0]
        {
            TransformSpace::Affine(Affine2d::from_cols(
                [x[0], x[1]],
                [y[0], y[1]],
                [t[0], t[1]],
            ))
        } else {
            TransformSpace::Projective(matrix)
        };
        Self {
            world: self.world.compose(local),
            fingerprint,
            snap: self.snap.inherit(snap),
        }
    }

    fn project(self, rect: Rect) -> Footprint {
        match Footprint::rect(rect) {
            Footprint::Rect(rect) => self
                .world
                .bounds(rect)
                .map_or(Footprint::Unbounded, Footprint::rect),
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Clip {
    bounds: Footprint,
    fingerprint: u64,
}

impl Clip {
    const ROOT: Self = Self {
        bounds: Footprint::Unbounded,
        fingerprint: 0,
    };
}

#[derive(Debug)]
struct Layer {
    key: RecordKey,
    fingerprint: u64,
    extent: Footprint,
    clip: Footprint,
    active: bool,
    has_content: bool,
    has_backdrop: bool,
    clears_destination: bool,
    destination_only: bool,
    outset: f32,
    clip_floor: usize,
    affects_transparent: bool,
}

#[derive(Debug)]
struct Blur {
    output: Footprint,
    sample: Footprint,
}

#[derive(Debug, Default)]
struct CommandScan {
    records: Vec<PaintRecord>,
    blurs: Vec<Blur>,
    transforms: Vec<Transform>,
    clips: Vec<Clip>,
    layers: Vec<Layer>,
    fonts: PaintBoundsCache,
}

impl CommandScan {
    fn collect(&mut self, frame: &Commands<'_>, marks: &mut Vec<(usize, PaintKey)>) -> bool {
        self.records.clear();
        self.blurs.clear();
        self.transforms.clear();
        self.clips.clear();
        self.layers.clear();
        self.fonts.bind(frame.list.font_scope());

        let commands = frame.list.commands();
        let mut start = 0;
        for (end, key) in marks.drain(..) {
            if self
                .segment(frame, Some(key), &commands[start..end])
                .is_none()
            {
                return false;
            }
            start = end;
        }
        self.segment(frame, None, &commands[start..]).is_some()
            && self.transforms.is_empty()
            && self.clips.is_empty()
            && self.layers.is_empty()
    }

    fn segment(
        &mut self,
        frame: &Commands<'_>,
        key: Option<PaintKey>,
        commands: &[DrawCmd],
    ) -> Option<()> {
        let mut paint = PendingPaint::default();
        let mut layer_ordinal = 0;
        for command in commands {
            let transform = self.transforms.last().copied().unwrap_or(Transform::ROOT);
            let clip_floor = self.layers.last().map_or(0, |layer| layer.clip_floor);
            let clip = self.clips[clip_floor..]
                .last()
                .copied()
                .unwrap_or(Clip::ROOT);
            let layer = self.layers.last().map_or(0, |layer| layer.fingerprint);
            let context = (transform.fingerprint, clip.fingerprint, layer);
            let fingerprint = || {
                let mut hash = DefaultHasher::new();
                context.hash(&mut hash);
                frame.list.hash_command(command, &mut hash);
                hash.finish()
            };
            match *command {
                DrawCmd::PushTransform(id) => self.transforms.push(transform.push(
                    *frame.list.transform(id)?,
                    fingerprint(),
                    frame.list.transform_snap(id)?,
                )),
                DrawCmd::PopTransform => {
                    self.transforms.pop()?;
                }
                DrawCmd::PushClip(shape) => self.clips.push(Clip {
                    bounds: clip.bounds.intersect(frame.clip_bounds(shape, transform)?),
                    fingerprint: fingerprint(),
                }),
                DrawCmd::PopClip => {
                    self.clips.pop()?;
                }
                DrawCmd::PushLayer {
                    bounds,
                    blend_mode,
                    effect,
                    opacity,
                } => {
                    let key = RecordKey::Layer(key?, layer_ordinal);
                    layer_ordinal += 1;
                    let mut hash = DefaultHasher::new();
                    fingerprint().hash(&mut hash);
                    key.hash(&mut hash);
                    let layer_effect = effect.and_then(|id| frame.list.layer_effect(id));
                    let affects_transparent = layer_effect
                        .and_then(|effect| effect.color_matrix)
                        .is_some_and(|matrix| {
                            matrix.rows[3][4].is_finite() && matrix.rows[3][4] > 0.0
                        });
                    let clears_destination = blend_mode.clears_without_source();
                    let active = (opacity > 0.0 || clears_destination)
                        && self.layers.last().is_none_or(|parent| parent.active);
                    let spatial = layer_effect.is_some_and(fret_render::LayerEffect::is_spatial);
                    let outset = layer_effect.map_or(0.0, fret_render::LayerEffect::outer_outset);
                    let deferred_clip = spatial || blend_mode.clips_layer_composite();
                    self.layers.push(Layer {
                        key,
                        fingerprint: hash.finish(),
                        extent: transform.project(bounds).expand(frame.pixel()),
                        clip: clip.bounds,
                        active,
                        has_content: false,
                        has_backdrop: false,
                        clears_destination,
                        destination_only: blend_mode.is_destination_mask(),
                        outset,
                        clip_floor: if deferred_clip {
                            self.clips.len()
                        } else {
                            clip_floor
                        },
                        affects_transparent,
                    });
                }
                DrawCmd::PopLayer => {
                    let layer = self.layers.pop()?;
                    if !layer.active {
                        continue;
                    }
                    let parent = self.layers.last_mut();
                    let output = layer.extent.expand(layer.outset).intersect(layer.clip);
                    if layer.outset > 0.0 && layer.has_content {
                        self.blurs.push(Blur {
                            output,
                            sample: layer.extent,
                        });
                    }
                    if layer.clears_destination
                        || layer.affects_transparent
                        || layer.has_content && (layer.has_backdrop || layer.outset > 0.0)
                    {
                        paint.flush(key, &mut self.records);
                        // A nested mask can clear pixels throughout its parent's allocation,
                        // including pixels outside the mask's sizing hint and child ink.
                        let bounds = if layer.clears_destination && parent.is_some() {
                            layer.clip
                        } else {
                            output
                        };
                        self.records.push(PaintRecord {
                            key: layer.key,
                            fingerprint: layer.fingerprint,
                            bounds,
                        });
                    }
                    if let Some(parent) = parent {
                        parent.has_backdrop |= layer.has_backdrop;
                        if (layer.has_content || layer.affects_transparent)
                            && !layer.clears_destination
                            && !layer.destination_only
                        {
                            parent.has_content = true;
                            parent.extent = parent.extent.union(output);
                        }
                    }
                }
                _ => {
                    if self.layers.last().is_some_and(|layer| !layer.active) {
                        continue;
                    }
                    let bounds =
                        frame.paint_bounds(command, transform, clip.bounds, &mut self.fonts);
                    if bounds.is_empty() {
                        continue;
                    }
                    paint.bounds = paint.bounds.union(bounds);
                    context.hash(&mut paint.hash);
                    frame
                        .list
                        .pixel_origin()
                        .map(f32::to_bits)
                        .hash(&mut paint.hash);
                    frame.list.hash_command(command, &mut paint.hash);
                    let mut extent = bounds;
                    let is_blur = if let DrawCmd::BackdropBlur { radius, .. } = *command {
                        // Include downsampling, bilinear filtering and pixel alignment in
                        // addition to the largest retained Gaussian or software blur kernel.
                        extent = bounds.expand(radius * 4.0 + 8.0 * frame.pixel());
                        self.blurs.push(Blur {
                            output: bounds,
                            sample: extent,
                        });
                        true
                    } else {
                        false
                    };
                    if let Some(layer) = self.layers.last_mut() {
                        layer.extent = layer.extent.union(extent);
                        layer.has_content = true;
                        layer.has_backdrop |= is_blur;
                    }
                }
            }
        }
        paint.flush(key, &mut self.records);
        Some(())
    }
}

#[derive(Default)]
struct PendingPaint {
    bounds: Footprint,
    hash: DefaultHasher,
    part: usize,
}

impl PendingPaint {
    fn flush(&mut self, key: Option<PaintKey>, records: &mut Vec<PaintRecord>) {
        if let Some(key) = key
            && !self.bounds.is_empty()
        {
            records.push(PaintRecord {
                key: RecordKey::Paint(key, self.part),
                fingerprint: std::mem::take(&mut self.hash).finish(),
                bounds: std::mem::take(&mut self.bounds),
            });
            self.part += 1;
        }
    }
}

struct Commands<'a> {
    list: &'a DrawList,
    text: &'a TextLayoutCache,
    scale: f32,
}

impl Commands<'_> {
    fn pixel(&self) -> f32 {
        if self.scale.is_finite() && self.scale > f32::MIN_POSITIVE {
            self.scale.recip()
        } else {
            1.0
        }
    }

    fn clip_bounds(&self, shape: ClipShape, transform: Transform) -> Option<Footprint> {
        let contour = self.list.resolve_clip(shape, None)?;
        if contour.axes == [false; 2] {
            return Some(Footprint::Unbounded);
        }
        let Some(world) = transform.world.affine() else {
            return Some(Footprint::Unbounded);
        };
        let projected = |contour: ClipContour<'_>| {
            if contour.is_empty() {
                Footprint::Empty
            } else {
                Footprint::rect(contour.coarse_bounds(world)).expand(self.pixel())
            }
        };
        let unsnapped = projected(contour);
        Some(match (shape, self.snap(transform)) {
            (ClipShape::Box(clip), Some(snap)) => {
                unsnapped.union(projected(clip.resolve(Some(snap))))
            }
            _ => unsnapped,
        })
    }

    fn snap(&self, transform: Transform) -> Option<PixelSnap> {
        if transform.snap != SnapMode::Pixel {
            return None;
        }
        PixelSnap::with_origin(
            self.scale,
            transform.world.affine()?,
            self.list.pixel_origin(),
        )
    }

    fn paint_bounds(
        &self,
        command: &DrawCmd,
        transform: Transform,
        clip: Footprint,
        fonts: &mut PaintBoundsCache,
    ) -> Footprint {
        let pixel = self.pixel();
        let snap = self.snap(transform);
        let projected = |rect: Rect, padding: f32| {
            let bound = |rect: Rect| transform.project(rect.outset(Default::default(), padding));
            let raw = bound(rect);
            snap.map_or(raw, |snap| raw.union(bound(snap.rect(rect))))
        };
        let bounds = match *command {
            DrawCmd::SdfQuad {
                bounds,
                paint,
                border_width,
                opacity,
                ..
            } if opacity > 0.0 => {
                if transform.world == TransformSpace::IDENTITY
                    && paint.is_none()
                    && border_width == Default::default()
                {
                    return projected(bounds, 0.0).intersect(clip);
                }
                let (shadow, ring) = paint
                    .and_then(|id| self.list.quad_paint(id))
                    .and_then(|paint| paint.decoration)
                    .and_then(|id| self.list.decoration(id))
                    .map_or((0.0, None), |decoration| {
                        quad_outsets(
                            [decoration.ring_width, decoration.ring_offset],
                            decoration.ring_color.a,
                            decoration.shadows,
                        )
                    });
                // A projected SDF quad can emit antialiasing outside its unpadded vertices.
                let fringe = if transform.world.affine().is_none() {
                    32.0
                } else {
                    1.5 * pixel
                };
                let body = projected(bounds, shadow + fringe)
                    .expand(2.0 * pixel)
                    .intersect(clip);
                if let Some(ring) = ring {
                    // Focus rings may escape the node's ancestor clip.
                    return body.union(projected(bounds, ring + fringe).expand(3.0 * pixel));
                }
                return body;
            }
            DrawCmd::BackdropBlur {
                bounds,
                radius,
                opacity,
                ..
            } => {
                if !radius.is_finite() || radius <= 0.0 || opacity <= 0.0 {
                    return Footprint::Empty;
                }
                projected(bounds, 0.0).expand(pixel)
            }
            DrawCmd::Sprite { bounds, .. } | DrawCmd::ExternalTexture { bounds, .. } => {
                projected(bounds, 0.0).expand(pixel)
            }
            DrawCmd::CustomMaterial { bounds, .. } | DrawCmd::RenderSlot { bounds, .. } => {
                transform.project(bounds)
            }
            DrawCmd::GlyphRun {
                source,
                offset,
                stroke_width,
                color,
                ..
            } if color.a > 0.0 => match source {
                GlyphRunSource::Icon { index, bounds } => self
                    .list
                    .icons()
                    .get(index as usize)
                    .map_or(Footprint::Unbounded, |icon| {
                        transform
                            .project(icon.paint_bounds(bounds, None))
                            .union(transform.project(icon.paint_bounds(bounds, snap)))
                            .expand(2.0 * pixel)
                    }),
                GlyphRunSource::Text { start, count }
                | GlyphRunSource::PrivateText { start, count } => {
                    fonts.run(self, start, count, offset, stroke_width, transform)
                }
            },
            DrawCmd::SdfQuad { .. } | DrawCmd::GlyphRun { .. } => Footprint::Empty,
            _ => Footprint::Unbounded,
        };
        bounds.intersect(clip)
    }
}

const MAX_CACHED_VARIABLE_GLYPHS: usize = 16_384;

#[derive(Debug, Clone, Copy)]
enum FontInkBounds {
    /// Static or default-location monochrome outline font: the OpenType `head`
    /// box conservatively encloses every unhinted glyph outline in em units.
    Uniform(Rect),
    /// Non-default variable monochrome outline font (for example automatic
    /// `opsz` or variable `wght`): measure conservative unhinted outline
    /// control-point bounds per `(font_id, glyph_id)` at the font's normalized
    /// variation location.
    VariableMonochrome,
    /// Color (`COLR`/`SVG`), bitmap (`sbix`/`CBDT`/`EBDT`), missing outline
    /// tables, or invalid font metrics: conservatively unbounded.
    Unbounded,
}

#[derive(Debug, Clone, Copy)]
enum GlyphInkBounds {
    /// Valid monochrome glyph with an empty outline (e.g. space).
    Empty,
    /// Conservative em-space ink box after synthetic embolden and skew.
    Rect(Rect),
    /// Outline unavailable, non-finite, or failed to draw.
    Unbounded,
}

/// Reusable font metrics for conservative bounds of standalone draw commands.
#[derive(Debug, Default)]
pub struct PaintBoundsCache {
    scope: Option<FontScope>,
    em_bounds: FxHashMap<u32, FontInkBounds>,
    glyph_bounds: FxHashMap<(u32, u16), GlyphInkBounds>,
    coords: Vec<skrifa::instance::NormalizedCoord>,
    draw_memory: Vec<u8>,
}

impl PaintBoundsCache {
    /// Local ink bounds before clipping or transforms. `None` requires full damage.
    /// The command must belong to `list`, with the same font scope as `text`.
    pub fn local_bounds(
        &mut self,
        list: &DrawList,
        command: &DrawCmd,
        text: &TextLayoutCache,
        scale: f32,
    ) -> Option<Rect> {
        if list.font_scope() != text.font_scope() {
            return None;
        }
        self.bind(list.font_scope());
        let frame = Commands { list, text, scale };
        match frame.paint_bounds(command, Transform::ROOT, Footprint::Unbounded, self) {
            Footprint::Empty => Some(Rect::default()),
            Footprint::Rect(rect) => Some(rect),
            Footprint::Unbounded => None,
        }
    }

    fn bind(&mut self, scope: FontScope) {
        if self.scope != Some(scope) {
            self.em_bounds.clear();
            self.glyph_bounds.clear();
            self.scope = Some(scope);
        }
    }

    fn run(
        &mut self,
        frame: &Commands<'_>,
        start: u32,
        count: u32,
        offset: [f32; 2],
        stroke_width: f32,
        transform: Transform,
    ) -> Footprint {
        let start = start as usize;
        let Some(glyphs) = frame
            .list
            .glyphs()
            .get(start..start.saturating_add(count as usize))
        else {
            return Footprint::Unbounded;
        };
        let pixel = frame.pixel();
        let raster_pixel = if let Some(world) = transform.world.affine() {
            let [a, b, c, d, ..] = world.to_cols_array();
            let zoom = a.hypot(b).max(c.hypot(d));
            pixel * (1.1 / zoom.clamp(0.25, 1.0)).max(1.0)
        } else {
            pixel
        };
        let mut bounds = Footprint::Empty;
        for glyph in glyphs.iter().filter(|glyph| glyph.key.size_px_q4 > 0) {
            let font_bounds = *self
                .em_bounds
                .entry(glyph.key.font_id)
                .or_insert_with(|| font_ink_bounds(frame.text, glyph.key.font_id));
            let em = match font_bounds {
                FontInkBounds::Uniform(rect) => rect,
                FontInkBounds::VariableMonochrome => {
                    match self.variable_glyph_bounds(
                        frame.text,
                        glyph.key.font_id,
                        glyph.key.glyph_id,
                    ) {
                        GlyphInkBounds::Empty => continue,
                        GlyphInkBounds::Rect(rect) => rect,
                        GlyphInkBounds::Unbounded => return Footprint::Unbounded,
                    }
                }
                FontInkBounds::Unbounded => return Footprint::Unbounded,
            };
            let size = f32::from(glyph.key.size_px_q4) * pixel / 16.0;
            // Hinting and mask rounding operate in raster pixels. Very large glyphs
            // can be rasterized at a smaller size and then restored.
            let pad = (4.0 * raster_pixel).max(size / 32.0) + stroke_width.max(0.0) * 0.5;
            let ink = Rect::new(
                glyph.x + offset[0] + em.x * size,
                glyph.y + offset[1] + em.y * size,
                em.width * size,
                em.height * size,
            );
            bounds = bounds.union(Footprint::rect(ink.outset(Default::default(), pad)));
        }
        match bounds {
            Footprint::Rect(rect) => transform.project(rect),
            other => other,
        }
    }

    fn variable_glyph_bounds(
        &mut self,
        fonts: &TextLayoutCache,
        font_id: u32,
        glyph_id: u16,
    ) -> GlyphInkBounds {
        let key = (font_id, glyph_id);
        if let Some(&cached) = self.glyph_bounds.get(&key) {
            return cached;
        }
        let measured = measure_variable_glyph_bounds(
            fonts,
            font_id,
            glyph_id,
            &mut self.coords,
            &mut self.draw_memory,
        );
        if self.glyph_bounds.len() >= MAX_CACHED_VARIABLE_GLYPHS {
            self.glyph_bounds.clear();
        }
        self.glyph_bounds.insert(key, measured);
        measured
    }
}

fn transform_em_bounds(
    source: fret_render::FontSource<'_>,
    left: f32,
    bottom: f32,
    right: f32,
    top: f32,
) -> Option<Rect> {
    if ![left, bottom, right, top].into_iter().all(f32::is_finite) || left > right || bottom > top {
        return None;
    }
    let outset = source.embolden_outset_em();
    let skew_deg = source.skew_degrees().unwrap_or(0.0);
    if !outset.is_finite() || !skew_deg.is_finite() {
        return None;
    }
    let bounds =
        Rect::new(left, -top, right - left, top - bottom).outset(Default::default(), outset);
    let skew = -skew_deg.to_radians().tan();
    if !skew.is_finite() {
        return None;
    }
    Some(Affine2d::from_cols([1.0, 0.0], [skew, 1.0], [0.0; 2]).bounds(bounds))
}

fn font_ink_bounds(fonts: &TextLayoutCache, id: u32) -> FontInkBounds {
    let Some(source) = fonts.resolve_font(id) else {
        return FontInkBounds::Unbounded;
    };
    use skrifa::{FontRef, MetadataProvider, Tag, raw::TableProvider};

    let Ok(face) = FontRef::from_index(source.data(), source.index()) else {
        return FontInkBounds::Unbounded;
    };
    let table = |tag| face.table_data(Tag::new(tag)).is_some();
    // Bitmap strikes and color layers are not bounded by monochrome outline boxes.
    if [b"COLR", b"SVG ", b"sbix", b"CBDT", b"EBDT"]
        .into_iter()
        .any(table)
    {
        return FontInkBounds::Unbounded;
    }
    let Ok(head) = face.head() else {
        return FontInkBounds::Unbounded;
    };
    let units = head.units_per_em();
    if units == 0 {
        return FontInkBounds::Unbounded;
    }
    // Non-default variable outlines can escape the static `head` box (e.g.
    // automatic `opsz` or variable `wght`); measure per-glyph unhinted control
    // hull bounds at the active variation coordinates instead.
    if source.normalized_coords().iter().any(|&coord| coord != 0) {
        return if face.outline_glyphs().format().is_none() {
            FontInkBounds::Unbounded
        } else {
            FontInkBounds::VariableMonochrome
        };
    }
    let [left, bottom, right, top] = [head.x_min(), head.y_min(), head.x_max(), head.y_max()]
        .map(|edge| f32::from(edge) / f32::from(units));
    if left >= right || bottom >= top {
        return FontInkBounds::Unbounded;
    }
    transform_em_bounds(source, left, bottom, right, top)
        .map_or(FontInkBounds::Unbounded, FontInkBounds::Uniform)
}

/// Conservative axis-aligned hull over all outline endpoints and Bézier control
/// points (by the convex hull property of quadratic/cubic Bézier curves, the
/// rendered curve is guaranteed to lie inside this rectangle).
struct OutlineHullPen {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    has_point: bool,
    invalid: bool,
}

impl Default for OutlineHullPen {
    fn default() -> Self {
        Self {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
            has_point: false,
            invalid: false,
        }
    }
}

impl OutlineHullPen {
    #[inline]
    fn include(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            self.invalid = true;
            return;
        }
        self.min_x = self.min_x.min(x);
        self.min_y = self.min_y.min(y);
        self.max_x = self.max_x.max(x);
        self.max_y = self.max_y.max(y);
        self.has_point = true;
    }
}

impl skrifa::outline::OutlinePen for OutlineHullPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.include(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.include(x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.include(cx0, cy0);
        self.include(x, y);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.include(cx0, cy0);
        self.include(cx1, cy1);
        self.include(x, y);
    }

    fn close(&mut self) {}
}

fn measure_variable_glyph_bounds(
    fonts: &TextLayoutCache,
    font_id: u32,
    glyph_id: u16,
    coords: &mut Vec<skrifa::instance::NormalizedCoord>,
    draw_memory: &mut Vec<u8>,
) -> GlyphInkBounds {
    use skrifa::{
        FontRef, GlyphId, MetadataProvider,
        instance::{LocationRef, NormalizedCoord, Size},
        outline::{DrawSettings, Hinting},
        raw::TableProvider,
    };

    let Some(source) = fonts.resolve_font(font_id) else {
        return GlyphInkBounds::Unbounded;
    };
    let Ok(face) = FontRef::from_index(source.data(), source.index()) else {
        return GlyphInkBounds::Unbounded;
    };
    let Ok(head) = face.head() else {
        return GlyphInkBounds::Unbounded;
    };
    let units = f32::from(head.units_per_em());
    if units <= 0.0 {
        return GlyphInkBounds::Unbounded;
    }
    let outlines = face.outline_glyphs();
    let Some(outline) = outlines.get(GlyphId::from(glyph_id)) else {
        // Monochrome fonts with no COLR/SVG/bitmap tables draw zero pixels
        // for missing outline slots (matching `GlyphRasterizer::render_into`).
        return GlyphInkBounds::Empty;
    };
    coords.clear();
    coords.extend(
        source
            .normalized_coords()
            .iter()
            .copied()
            .map(NormalizedCoord::from_bits),
    );
    let location = LocationRef::new(coords);
    draw_memory.resize(outline.draw_memory_size(Hinting::None), 0);
    let settings =
        DrawSettings::unhinted(Size::unscaled(), location).with_memory(Some(draw_memory));
    let mut pen = OutlineHullPen::default();
    if outline.draw(settings, &mut pen).is_err() || pen.invalid {
        return GlyphInkBounds::Unbounded;
    }
    if !pen.has_point {
        return GlyphInkBounds::Empty;
    }
    let [left, bottom, right, top] =
        [pen.min_x, pen.min_y, pen.max_x, pen.max_y].map(|v| v / units);
    transform_em_bounds(source, left, bottom, right, top)
        .map_or(GlyphInkBounds::Unbounded, GlyphInkBounds::Rect)
}

#[cfg(test)]
#[test]
fn footprint_union_covers_visible_ink_beside_a_distant_rectangle() {
    let distant = Footprint::rect(Rect::new(-1_073_741_824.0, 0.0, 10.0, 10.0));
    let visible = Rect::new(0.0, 0.0, 32.0, 32.0);
    let mut damage = DamageRegion::EMPTY;
    distant.union(Footprint::rect(visible)).add_to(&mut damage);
    assert_eq!(damage.clip_to_bounds(visible), DamageRegion::from(visible));
}

#[cfg(test)]
#[test]
fn forgotten_surfaces_stay_bounded_across_repeated_mount_unmount_cycles() {
    use crate::{
        NodeKind, NodeStyle, UiTree,
        layout::{LayoutPass, Length, RootSizing, ViewportMetrics},
        paint::{PaintCache, extract_draw_list_with_damage},
        text::TextLayoutCache,
    };
    use fret_render::Color;

    let mut tree = UiTree::new();
    let persistent = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(40.0);
            style.height = Length::Px(20.0);
            style.background = Color::WHITE;
        }),
    );
    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let viewport = ViewportMetrics::new([120.0, 60.0]);

    for _ in 0..500 {
        let transient = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(24.0);
                style.height = Length::Px(12.0);
                style.background = Color::BLACK;
            }),
        );
        tree.layout(
            LayoutPass::new(viewport)
                .for_root(transient, RootSizing::Surface)
                .with_text(&mut text, 1.0),
        );
        let _ =
            extract_draw_list_with_damage(&tree, transient, &mut text, &mut cache, 1.0, &mut list);
        assert!(tree.remove_subtree(transient));

        tree.layout(
            LayoutPass::new(viewport)
                .for_root(persistent, RootSizing::Surface)
                .with_text(&mut text, 1.0),
        );
        let _ =
            extract_draw_list_with_damage(&tree, persistent, &mut text, &mut cache, 1.0, &mut list);
    }

    assert!(
        cache.forgotten_surface_count() <= MAX_FORGOTTEN_SURFACES,
        "expected forgotten surfaces <= {MAX_FORGOTTEN_SURFACES}, got {}",
        cache.forgotten_surface_count()
    );
}
