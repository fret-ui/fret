//! Connects verified image assets to the host's texture publications.

mod icons;
pub use icons::IconRegistrationError;
pub(crate) use icons::IconRegistry;
pub(super) use icons::{IconInputs, IconSample, same_icon, validate as validate_icon_name};

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::Ordering},
};

use fret_core::{NodeId, NodeKind, OccupantId, TextureResolution, UiTree};
use fret_loader::schema::BuiltinProp;
use fret_render::{Color, TextureFit, TextureId, UvRect};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    DataStore, PathId, PathOrigin,
    asset::{
        AssetUri, binding_path, binding_path_str, binding_uri, find_asset_path, texture_resolution,
    },
    store::{FlushStats, bundle_changes::Subscription},
};

use super::{FretBundle, MountedBundle};

pub(super) fn is_texture_primitive(tag: &str) -> bool {
    matches!(tag, "image" | "sprite" | "nine_slice" | "viewport")
}

#[derive(Debug, Clone, Default)]
pub(super) struct TexturePaths(BTreeMap<u32, SmolStr>);

impl TexturePaths {
    pub(super) fn read(bundle: &FretBundle) -> Self {
        let mut paths = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut ambiguous = BTreeSet::new();
        for id in 0..bundle.asset_count() {
            let Some(asset) = bundle.asset(id).filter(|asset| asset.kind == 2) else {
                continue;
            };
            let Some(uri) = bundle
                .string(asset.path_id)
                .and_then(|path| AssetUri::new(path).ok())
            else {
                continue;
            };
            let path = binding_path(&uri);
            if !seen.insert(path.clone()) {
                ambiguous.insert(path.clone());
            }
            paths.insert(id, path);
        }
        // Distinct package assets may have the same relative name. Their host
        // bindings must use the digest supplied in BundleMountOptions.
        paths.retain(|_, path| !ambiguous.contains(path));
        Self(paths)
    }

    pub(super) fn bind(&self, store: &mut DataStore) -> Vec<PathId> {
        self.0
            .values()
            .map(|name| store.path_with_origin(name, PathOrigin::Asset))
            .collect()
    }

    fn path(&self, store: &DataStore, asset: u32) -> Option<PathId> {
        store.find_path(self.0.get(&asset)?)
    }
}

pub(crate) struct TextureInputs {
    work: Mutex<TextureWork>,
}

#[derive(Default)]
struct TextureWork {
    changes: Option<Subscription>,
    tree_changes: Option<Subscription>,
    static_paths: FxHashSet<PathId>,
    readers: FxHashMap<PathId, SmallVec<[NodeId; 2]>>,
    bindings: FxHashMap<NodeId, TextureBinding>,
    pending: FxHashSet<NodeId>,
    deferred_nodes: FxHashSet<NodeId>,
    deferred_removals: FxHashSet<PathId>,
    owner: Option<crate::store::MountToken>,
}

struct TextureBinding {
    index: usize,
    occupant: OccupantId,
    textures: NodeTextures,
    paths: [Option<PathId>; 3],
}

fn subscribe_or_activate(sub: &mut Option<Subscription>, store: &mut DataStore, path: PathId) {
    if let Some(existing) = sub {
        if existing.reads(path) {
            existing.set_active(store, path, true);
        } else {
            existing.ensure_path(store, path);
        }
    } else {
        *sub = store
            .bundle_changes
            .subscribe_filtered(vec![path], |_| true);
    }
}

fn unsubscribe_dynamic(sub: &mut Option<Subscription>, store: &mut DataStore, path: PathId) {
    if let Some(existing) = sub {
        existing.remove_path(store, path);
        if existing.is_empty() {
            *sub = None;
        }
    }
}

impl TextureInputs {
    pub(in crate::runtime::mount) fn renew(&self, node: NodeId, occupant: fret_core::OccupantId) {
        if let Some(binding) = self.work().bindings.get_mut(&node) {
            binding.occupant = occupant;
        }
    }

    pub(super) fn new(
        mount: &MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
    ) -> Option<Arc<Self>> {
        let static_list = mount.bundle.pools.texture_paths.bind(store);
        let static_paths: FxHashSet<PathId> = static_list.iter().copied().collect();
        let mut paths = static_list;
        let mut work = TextureWork {
            static_paths,
            owner: mount.binding_owner(),
            ..Default::default()
        };
        for (&node, textures) in &mount.bundle.lifecycle.tables.published_textures {
            let binding_paths = textures.bind_paths(&mount.bundle.pools.texture_paths, store);
            if let (Some(index), Some(occupant)) = (mount.node_index(node), tree.occupant_id(node))
                && binding_paths.iter().any(Option::is_some)
            {
                for path in unique_paths(binding_paths) {
                    if !work.static_paths.contains(&path) {
                        paths.push(path);
                    }
                    work.readers.entry(path).or_default().push(node);
                }
                work.bindings.insert(
                    node,
                    TextureBinding {
                        index,
                        occupant,
                        textures: textures.clone(),
                        paths: binding_paths,
                    },
                );
            }
        }
        paths.sort_unstable();
        paths.dedup();
        if paths.is_empty()
            && !mount
                .bundle
                .nodes
                .iter()
                .any(|node| is_texture_primitive(&node.tag))
        {
            return None;
        }
        if !paths.is_empty() {
            work.changes = store
                .bundle_changes
                .subscribe_filtered(paths.clone(), |path| work.readers.contains_key(&path));
            work.tree_changes = store
                .bundle_changes
                .subscribe_filtered(paths, |path| work.readers.contains_key(&path));
        }
        let inputs = Arc::new(Self {
            work: Mutex::new(work),
        });
        let mounts = store.compiled_texture_inputs.entry(tree.id()).or_default();
        mounts.retain(|mount| mount.strong_count() != 0);
        mounts.push(Arc::downgrade(&inputs));
        Some(inputs)
    }

    fn work(&self) -> MutexGuard<'_, TextureWork> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn set_binding_owner(&self, owner: crate::store::MountToken) {
        self.work().owner = Some(owner);
    }

    pub(super) fn pending(&self, store: &DataStore) -> bool {
        let work = self.work();
        work.changes.as_ref().is_some_and(|changes| {
            changes.any_pending(store, |path| work.readers.contains_key(&path))
        })
    }

    pub(super) fn collect(&self, store: &DataStore, tree: &UiTree, mut visit: impl FnMut(usize)) {
        let work = self.work();
        let Some(changes) = &work.changes else {
            return;
        };
        changes.drain_paths(store, |path| {
            work.readers
                .get(&path)
                .into_iter()
                .flatten()
                .filter_map(|node| work.bindings.get(node))
                .filter(|binding| binding.occupant.is_live_in(tree))
                .map(|binding| binding.index)
                .for_each(&mut visit);
        });
    }

    pub(super) fn reads(&self, path: PathId) -> bool {
        self.work().readers.contains_key(&path)
    }

    pub(super) fn inherit_pending(&self, store: &mut DataStore, previous: &Self) {
        let mut next = self.work();
        let prev = previous.work();
        if let (Some(n), Some(p)) = (&next.changes, &prev.changes) {
            n.inherit_pending(store, p);
        }
        if let (Some(n), Some(p)) = (&next.tree_changes, &prev.tree_changes) {
            n.inherit_pending(store, p);
        }
        next.pending.extend(prev.pending.iter().copied());
    }

    pub(super) fn remove_node(&self, store: &mut DataStore, node: NodeId) {
        let mut work = self.work();
        work.deferred_nodes.remove(&node);
        work.pending.remove(&node);
        let Some(old) = work.bindings.remove(&node) else {
            return;
        };
        for path in unique_paths(old.paths) {
            let empty = if let std::collections::hash_map::Entry::Occupied(mut entry) =
                work.readers.entry(path)
            {
                let readers = entry.get_mut();
                if let Some(position) = readers.iter().position(|&reader| reader == node) {
                    readers.swap_remove(position);
                }
                if readers.is_empty() {
                    entry.remove();
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if empty {
                if work.static_paths.contains(&path) {
                    if let Some(changes) = &work.changes {
                        changes.set_active(store, path, false);
                    }
                    if let Some(tree_changes) = &work.tree_changes {
                        tree_changes.set_active(store, path, false);
                    }
                } else {
                    unsubscribe_dynamic(&mut work.changes, store, path);
                    unsubscribe_dynamic(&mut work.tree_changes, store, path);
                    work.deferred_removals.remove(&path);
                }
            }
        }
    }

    pub(super) fn reconcile_deferred(&self, store: &mut DataStore) {
        let mut work = self.work();
        if work.deferred_removals.is_empty() && work.deferred_nodes.is_empty() {
            return;
        }
        let removals: SmallVec<[PathId; 4]> = work.deferred_removals.drain().collect();
        for path in removals {
            if !work.readers.contains_key(&path) && !work.static_paths.contains(&path) {
                unsubscribe_dynamic(&mut work.changes, store, path);
                unsubscribe_dynamic(&mut work.tree_changes, store, path);
            }
        }
        let nodes: SmallVec<[NodeId; 4]> = work.deferred_nodes.drain().collect();
        for node in nodes {
            let mut next_paths = None;
            if let Some(binding) = work.bindings.get_mut(&node) {
                for (slot, sample) in binding.textures.sample_slots() {
                    if let Some(sample) = sample.filter(|s| !s.direct)
                        && let TextureSource::Dynamic(uri) = &sample.source
                    {
                        let path =
                            store.path_with_origin(&binding_path_str(uri), PathOrigin::Asset);
                        binding.paths[slot] = Some(path);
                    }
                }
                next_paths = Some(binding.paths);
            }
            if let Some(paths) = next_paths {
                for path in unique_paths(paths) {
                    work.deferred_removals.remove(&path);
                    let readers = work.readers.entry(path).or_default();
                    let was_empty = readers.is_empty();
                    if !readers.contains(&node) {
                        readers.push(node);
                    }
                    let need_sub = was_empty
                        || work.changes.as_ref().is_none_or(|s| !s.reads(path))
                        || work.tree_changes.as_ref().is_none_or(|s| !s.reads(path));
                    if need_sub {
                        subscribe_or_activate(&mut work.changes, store, path);
                        subscribe_or_activate(&mut work.tree_changes, store, path);
                    }
                }
            }
        }
    }

    fn is_synced(
        &self,
        node: NodeId,
        index: usize,
        occupant: OccupantId,
        textures: &NodeTextures,
    ) -> bool {
        let work = self.work();
        !work.deferred_nodes.contains(&node)
            && work.bindings.get(&node).is_some_and(|binding| {
                binding.index == index
                    && binding.occupant == occupant
                    && binding.textures == *textures
            })
    }

    fn update(&self, store: &DataStore, node: NodeId, binding: Option<TextureBinding>) {
        let mut work = self.work();
        let before = work
            .bindings
            .remove(&node)
            .map_or([None; 3], |binding| binding.paths);
        let after = binding.as_ref().map_or([None; 3], |binding| binding.paths);
        let mut needs_deferred = false;
        for path in unique_paths(before).filter(|path| !after.contains(&Some(*path))) {
            let empty = if let std::collections::hash_map::Entry::Occupied(mut entry) =
                work.readers.entry(path)
            {
                let readers = entry.get_mut();
                if let Some(position) = readers.iter().position(|&reader| reader == node) {
                    readers.swap_remove(position);
                }
                if readers.is_empty() {
                    entry.remove();
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if empty {
                if let Some(changes) = &work.changes {
                    changes.set_active(store, path, false);
                }
                if let Some(tree_changes) = &work.tree_changes {
                    tree_changes.set_active(store, path, false);
                }
                if !work.static_paths.contains(&path) {
                    work.deferred_removals.insert(path);
                    needs_deferred = true;
                }
            }
        }
        let mut node_needs_deferred = false;
        for path in unique_paths(after) {
            work.deferred_removals.remove(&path);
            let subscribed = work.changes.as_ref().is_some_and(|s| s.reads(path))
                && work.tree_changes.as_ref().is_some_and(|s| s.reads(path));
            if subscribed {
                let was_empty = {
                    let readers = work.readers.entry(path).or_default();
                    let was_empty = readers.is_empty();
                    if !readers.contains(&node) {
                        readers.push(node);
                    }
                    was_empty
                };
                if was_empty {
                    if let Some(changes) = &work.changes {
                        changes.set_active(store, path, true);
                    }
                    if let Some(tree_changes) = &work.tree_changes {
                        tree_changes.set_active(store, path, true);
                    }
                }
            } else {
                node_needs_deferred = true;
            }
        }
        if let Some(binding) = binding {
            if binding.textures.has_unresolved_dynamic(&binding.paths) {
                node_needs_deferred = true;
            }
            if node_needs_deferred {
                work.deferred_nodes.insert(node);
                needs_deferred = true;
            } else {
                work.deferred_nodes.remove(&node);
            }
            work.bindings.insert(node, binding);
        } else {
            work.deferred_nodes.remove(&node);
        }
        work.pending.remove(&node);
        if needs_deferred {
            store.deferred_texture_sync.store(true, Ordering::Release);
        }
    }

    fn flush(&self, tree: &mut UiTree, store: &DataStore, stats: &mut FlushStats) {
        let mut work = self.work();
        let suspended = work
            .owner
            .and_then(|owner| store.mount_changes(owner))
            .filter(|changes| changes.has_subtree_bindings());
        let TextureWork {
            tree_changes,
            readers,
            bindings,
            pending,
            ..
        } = &mut *work;
        if let Some(tree_changes) = tree_changes {
            tree_changes.drain_paths(store, |path| {
                pending.extend(readers.get(&path).into_iter().flatten().copied());
            });
        }
        pending.retain(|node| {
            let Some(binding) = bindings
                .get_mut(node)
                .filter(|binding| binding.occupant.is_live_in(tree))
            else {
                return false;
            };
            if suspended.is_some_and(|changes| {
                std::iter::successors(Some(*node), |&ancestor| tree.parent(ancestor))
                    .any(|ancestor| changes.suspends_bindings(ancestor))
            }) {
                return true;
            }
            if !tree.is_painted(*node)
                || tree.is_exiting_snapshot(*node)
                || crate::store::in_closing_layer(tree, *node, store.closing_layers())
            {
                return true;
            }
            stats.bindings_evaluated += 1;
            stats.bindings_patched += usize::from(binding.refresh(tree, store));
            false
        });
    }
}

fn unique_paths(paths: [Option<PathId>; 3]) -> impl Iterator<Item = PathId> {
    paths
        .into_iter()
        .enumerate()
        .filter_map(move |(index, path)| {
            (!paths[..index].contains(&path)).then_some(path).flatten()
        })
}

impl DataStore {
    pub(crate) fn sync_deferred_texture_inputs(&mut self) {
        if !self.deferred_texture_sync.swap(false, Ordering::AcqRel) {
            return;
        }
        let mut live = SmallVec::<[Arc<TextureInputs>; 4]>::new();
        for mounts in self.compiled_texture_inputs.values_mut() {
            mounts.retain(|mount| {
                if let Some(inputs) = mount.upgrade() {
                    live.push(inputs);
                    true
                } else {
                    false
                }
            });
        }
        for inputs in live {
            inputs.reconcile_deferred(self);
        }
    }

    pub(crate) fn flush_compiled_textures(&self, tree: &mut UiTree, stats: &mut FlushStats) {
        for mount in self
            .compiled_texture_inputs
            .get(&tree.id())
            .into_iter()
            .flatten()
        {
            if let Some(inputs) = mount.upgrade() {
                inputs.flush(tree, self, stats);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TextureSource {
    Asset(u32),
    Dynamic(SmolStr),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TextureSample {
    pub(super) source: TextureSource,
    pub(super) resolution: TextureResolution,
    published: bool,
    pub(super) direct: bool,
}

impl TextureSample {
    /// The explicit resource state supplied through the store.
    pub(super) fn published_resolution(&self) -> Option<TextureResolution> {
        self.published.then_some(self.resolution)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct BackgroundImage {
    pub(super) tint: Color,
    pub(super) fit: u8,
    pub(super) repeat: u8,
    pub(super) sampling: u8,
    pub(super) slice_insets: [f32; 4],
}

impl BackgroundImage {
    pub(super) fn publish(self, tree: &mut UiTree, node: NodeId, texture: TextureId) {
        use slotmap::Key as _;
        let slot = (node.data().as_ffi() as u32) & 0x3fff_ffff;
        let template = fret_render::PaintTemplateId(0x8000_0000 | slot);
        let ink = fret_render::PaintInkRef::new(slot);
        tree.set_themed_paint_ink(None, ink, self.tint);
        tree.set_bg_image_template(
            template,
            fret_render::BgImageRomTemplate::new(
                texture.0,
                ink,
                self.fit,
                self.repeat,
                self.sampling,
                0,
                self.slice_insets,
            ),
        );
        tree.set_node_themed_background(
            node,
            fret_core::ThemedBackground::new(None, Some(template)),
        );
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct NodeTextures {
    pub(super) primary: Option<(BuiltinProp, TextureSample)>,
    pub(super) fallback: Option<TextureSample>,
    pub(super) background: Option<(TextureSample, BackgroundImage)>,
    pub(super) sprite_fit: TextureFit,
    pub(super) sprite_uv: UvRect,
    pub(super) sprite_nine_slice: Option<fret_render::NineSliceInsets>,
    pub(super) sprite_nine_slice_style: Option<fret_render::NineSliceStyle>,
    pub(super) sprite_radial_fill: Option<fret_render::SpriteRadialFill>,
    pub(super) optional_sprite: bool,
    pub(super) has_source_prop: bool,
    pub(super) fallback_color: Option<Color>,
}

impl NodeTextures {
    pub(super) fn is_empty(&self) -> bool {
        self.primary.is_none() && self.fallback.is_none() && self.background.is_none()
    }

    fn sample_slots(&self) -> [(usize, Option<&TextureSample>); 3] {
        [
            (0, self.primary.as_ref().map(|(_, sample)| sample)),
            (1, self.fallback.as_ref()),
            (2, self.background.as_ref().map(|(sample, _)| sample)),
        ]
    }

    fn has_dynamic_source(&self) -> bool {
        self.sample_slots().into_iter().any(|(_, sample)| {
            sample.is_some_and(|s| !s.direct && matches!(s.source, TextureSource::Dynamic(_)))
        })
    }

    fn has_unresolved_dynamic(&self, paths: &[Option<PathId>; 3]) -> bool {
        self.sample_slots().into_iter().any(|(slot, sample)| {
            sample.is_some_and(|s| !s.direct && matches!(s.source, TextureSource::Dynamic(_)))
                && paths[slot].is_none()
        })
    }

    fn paths(&self, paths: &TexturePaths, store: &DataStore) -> [Option<PathId>; 3] {
        self.sample_slots().map(|(_, sample)| {
            let sample = sample.filter(|sample| !sample.direct)?;
            match &sample.source {
                TextureSource::Asset(id) => paths.path(store, *id),
                TextureSource::Dynamic(uri) => find_asset_path(store, uri),
            }
        })
    }

    fn bind_paths(&self, paths: &TexturePaths, store: &mut DataStore) -> [Option<PathId>; 3] {
        self.sample_slots().map(|(_, sample)| {
            let sample = sample.filter(|sample| !sample.direct)?;
            match &sample.source {
                TextureSource::Asset(id) => paths.path(store, *id),
                TextureSource::Dynamic(uri) => {
                    Some(store.path_with_origin(&binding_path_str(uri), PathOrigin::Asset))
                }
            }
        })
    }
}

impl TextureBinding {
    fn refresh(&mut self, tree: &mut UiTree, store: &DataStore) -> bool {
        let node = self.occupant.node();
        let Some(current_kind) = tree.kind(node).cloned() else {
            return false;
        };
        let refresh = |sample: &mut TextureSample, path: PathId| {
            let prev_res = sample.resolution;
            let prev_pub = sample.published;
            let value = store
                .is_initialized(path)
                .then(|| store.public_value(path))
                .flatten();
            sample.resolution = texture_resolution(value);
            sample.published = value.is_some();
            sample.resolution != prev_res || sample.published != prev_pub
        };
        let [primary, fallback, background] = self.paths;
        let mut changed = false;
        let mut resource = tree.texture_resource(node).copied().unwrap_or_default();
        let mut uri = None;
        let mut primary_changed = false;
        if let Some((_, sample)) = &mut self.textures.primary
            && let Some(path) = primary
        {
            primary_changed = refresh(sample, path);
            if primary_changed {
                resource.resolution = sample.published_resolution();
                uri = store
                    .resolve_path(path)
                    .and_then(binding_uri)
                    .filter(|_| sample.published);
                resource.fallback_color = self.textures.fallback_color;
            }
        }
        let mut fallback_changed = false;
        if let Some(sample) = &mut self.textures.fallback {
            fallback_changed = fallback.is_some_and(|path| refresh(sample, path));
            if primary_changed || fallback_changed {
                resource.fallback_texture = ready_texture(sample.resolution);
            }
        }
        if (primary_changed || fallback_changed)
            && (self.textures.primary.is_some() || self.textures.has_source_prop)
        {
            let primary_sample = self.textures.primary.as_ref().map(|(_, sample)| sample);
            let texture = primary_sample.and_then(|sample| ready_texture(sample.resolution));
            let published = primary_sample.is_some_and(|sample| sample.published);
            let has_fallback = self
                .textures
                .fallback
                .as_ref()
                .and_then(|fb| ready_texture(fb.resolution))
                .is_some()
                || self.textures.fallback_color.is_some();
            let should_be_sprite = !self.textures.optional_sprite || published || has_fallback;
            let promoted_from_box = matches!(current_kind, NodeKind::Box) && should_be_sprite;
            let next_kind = match current_kind {
                NodeKind::Sprite { .. } if self.textures.optional_sprite && !should_be_sprite => {
                    Some(NodeKind::Box)
                }
                NodeKind::Sprite { uv, nine_slice, .. } => Some(NodeKind::Sprite {
                    texture: texture.unwrap_or(TextureId(0)),
                    uv,
                    nine_slice,
                }),
                NodeKind::Viewport {
                    uv,
                    fit,
                    interactive,
                    ..
                } => Some(NodeKind::Viewport {
                    texture,
                    uv,
                    fit,
                    interactive,
                }),
                NodeKind::Box if self.textures.optional_sprite && should_be_sprite => {
                    Some(NodeKind::Sprite {
                        texture: texture.unwrap_or(TextureId(0)),
                        uv: self.textures.sprite_uv,
                        nine_slice: self.textures.sprite_nine_slice,
                    })
                }
                _ => None,
            };
            if let Some(kind) = next_kind.filter(|kind| tree.kind(node) != Some(kind)) {
                changed |= tree
                    .node_mut(node)
                    .is_ok_and(|mut node| node.set_kind(kind).is_ok());
                if promoted_from_box {
                    changed |= tree.set_sprite_fit(node, self.textures.sprite_fit);
                    if let Some(style) = self.textures.sprite_nine_slice_style
                        && tree.nine_slice_style(node) != style
                    {
                        changed |= tree.set_nine_slice_style(node, style).is_ok();
                    }
                    if let Some(fill) = self.textures.sprite_radial_fill
                        && tree.sprite_radial_fill(node) != Some(fill)
                    {
                        changed |= tree.set_sprite_radial_fill(node, Some(fill)).is_ok();
                    }
                } else {
                    changed |= tree.set_sprite_fit(node, self.textures.sprite_fit);
                }
            }
        }
        if primary_changed {
            changed |= tree
                .set_texture_asset_resource(node, uri, resource)
                .unwrap_or(false);
        } else if fallback_changed {
            changed |= tree.set_texture_resource(node, resource).unwrap_or(false);
        }
        if let Some((sample, image)) = &mut self.textures.background
            && let Some(path) = background
            && refresh(sample, path)
        {
            if let Some(texture) = ready_texture(sample.resolution) {
                image.publish(tree, node, texture);
                changed = true;
            } else {
                changed |=
                    tree.set_node_themed_background(node, fret_core::ThemedBackground::default());
            }
        }
        changed
    }
}

pub(super) fn ready_texture(resolution: TextureResolution) -> Option<TextureId> {
    match resolution {
        TextureResolution::Ready(texture) if texture.0 != 0 => Some(texture),
        _ => None,
    }
}

impl MountedBundle {
    pub(super) fn resolve_image(
        &self,
        bundle: &FretBundle,
        paths: Option<&TexturePaths>,
        store: &DataStore,
        id: u32,
    ) -> Option<TextureSample> {
        let asset = bundle.asset(id).filter(|asset| asset.kind == 2)?;
        let direct = self
            .host
            .inputs
            .textures
            .get(&asset.digest)
            .copied()
            .filter(|texture| texture.0 != 0);
        let (resolution, published) = if let Some(texture) = direct {
            (TextureResolution::Ready(texture), false)
        } else {
            let value = paths
                .and_then(|paths| paths.path(store, id))
                .filter(|&path| store.is_initialized(path))
                .and_then(|path| store.public_value(path));
            (texture_resolution(value), value.is_some())
        };
        Some(TextureSample {
            source: TextureSource::Asset(id),
            resolution,
            published,
            direct: direct.is_some(),
        })
    }

    pub(super) fn resolve_dynamic_uri(
        &self,
        store: &DataStore,
        uri: SmolStr,
    ) -> Option<TextureSample> {
        if self.bundle.sandbox.is_some() {
            return None;
        }
        let value = find_asset_path(store, &uri)
            .filter(|&path| store.is_initialized(path))
            .and_then(|path| store.public_value(path));
        Some(TextureSample {
            source: TextureSource::Dynamic(uri),
            resolution: texture_resolution(value),
            published: value.is_some(),
            direct: false,
        })
    }

    pub(super) fn sync_dynamic_textures(&mut self, tree: &UiTree, store: &mut DataStore) {
        if let Some(inputs) = self.bundle.lifecycle.resources.texture_inputs.clone() {
            inputs.reconcile_deferred(store);
        } else if !self.bundle.lifecycle.tables.published_textures.is_empty()
            || self
                .bundle
                .nodes
                .iter()
                .any(|node| is_texture_primitive(&node.tag))
        {
            let textures = TextureInputs::new(self, tree, store);
            if let (Some(inputs), Some(owner)) = (&textures, self.binding_owner()) {
                inputs.set_binding_owner(owner);
            }
            self.bundle.lifecycle.resources.texture_inputs = textures;
        }
    }

    pub(super) fn publish_texture_sample(
        &mut self,
        index: usize,
        tree: &UiTree,
        store: &DataStore,
        textures: NodeTextures,
    ) {
        let node = self.bundle.nodes[index].node;
        if let Some(previous) = self.bundle.lifecycle.tables.published_textures.get(&node)
            && *previous == textures
            && self
                .bundle
                .lifecycle
                .resources
                .texture_inputs
                .as_ref()
                .is_none_or(|inputs| {
                    tree.occupant_id(node)
                        .is_some_and(|occupant| inputs.is_synced(node, index, occupant, &textures))
                })
        {
            return;
        }
        if let Some(inputs) = &self.bundle.lifecycle.resources.texture_inputs {
            let paths = textures.paths(&self.bundle.pools.texture_paths, store);
            let keep_binding = paths.iter().any(Option::is_some) || textures.has_dynamic_source();
            let binding = tree
                .occupant_id(node)
                .filter(|_| keep_binding)
                .map(|occupant| TextureBinding {
                    index,
                    occupant,
                    textures: textures.clone(),
                    paths,
                });
            if binding.is_some()
                || self
                    .bundle
                    .lifecycle
                    .tables
                    .published_textures
                    .contains_key(&node)
            {
                inputs.update(store, node, binding);
            }
        }
        if !textures.is_empty() {
            self.bundle
                .lifecycle
                .tables
                .published_textures
                .insert(node, textures);
        } else {
            self.bundle
                .lifecycle
                .tables
                .published_textures
                .remove(&node);
        }
    }

    /// Returns the canonical asset URI for the winning declaration.
    pub fn asset_uri<'a>(&self, store: &'a DataStore, node: NodeId, name: &str) -> Option<&'a str> {
        self.ensure_mounted(store).ok()?;
        let textures = self.bundle.lifecycle.tables.published_textures.get(&node)?;
        let tag = self.tag(node)?;
        let name = super::style::property_key(tag, name);
        let sample = if name == "fallback-texture" {
            textures.fallback.as_ref()?
        } else if name == "bg-image" {
            &textures.background.as_ref()?.0
        } else {
            let (prop, sample) = textures.primary.as_ref()?;
            super::style::property_matches(tag, prop.as_str(), &name).then_some(sample)?
        };
        let path = match &sample.source {
            TextureSource::Asset(id) => self.bundle.pools.texture_paths.path(store, *id)?,
            TextureSource::Dynamic(uri) => find_asset_path(store, uri)?,
        };
        crate::asset::binding_uri(store.resolve_path(path)?)
    }

    pub(crate) fn node_resource_status(&self, node: NodeId) -> Option<fret_core::ResourceStatus> {
        self.node_index(node)?;
        if let Some(inputs) = &self.bundle.lifecycle.resources.texture_inputs
            && let Some(binding) = inputs.work().bindings.get(&node)
        {
            return Some(binding.textures.primary.as_ref()?.1.resolution.status());
        }
        Some(
            self.bundle
                .lifecycle
                .tables
                .published_textures
                .get(&node)?
                .primary
                .as_ref()?
                .1
                .resolution
                .status(),
        )
    }
}
