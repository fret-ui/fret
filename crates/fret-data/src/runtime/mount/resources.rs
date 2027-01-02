//! Connects verified image assets to the host's texture publications.

mod icons;
pub use icons::IconRegistrationError;
pub(crate) use icons::IconRegistry;
pub(super) use icons::{IconInputs, IconSample, same_icon, validate as validate_icon_name};

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use fret_core::{NodeId, NodeKind, OccupantId, TextureResolution, UiTree};
use fret_loader::schema::BuiltinProp;
use fret_render::{Color, TextureFit, TextureId, UvRect};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    DataStore, PathId, PathOrigin,
    asset::{AssetUri, binding_path, binding_uri, texture_resolution},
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
    changes: Subscription,
    tree_changes: Subscription,
    work: Mutex<TextureWork>,
}

#[derive(Default)]
struct TextureWork {
    readers: FxHashMap<PathId, SmallVec<[NodeId; 2]>>,
    bindings: FxHashMap<NodeId, TextureBinding>,
    pending: FxHashSet<NodeId>,
    owner: Option<crate::store::MountToken>,
}

struct TextureBinding {
    index: usize,
    occupant: OccupantId,
    textures: NodeTextures,
    paths: [Option<PathId>; 3],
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
        let mut paths = mount.bundle.pools.texture_paths.bind(store);
        paths.sort_unstable();
        let mut work = TextureWork {
            owner: mount.binding_owner(),
            ..Default::default()
        };
        for (&node, textures) in &mount.bundle.lifecycle.tables.published_textures {
            let binding_paths = textures.paths(&mount.bundle.pools.texture_paths, store);
            if let (Some(index), Some(occupant)) = (mount.node_index(node), tree.occupant_id(node))
                && binding_paths.iter().any(Option::is_some)
            {
                for path in unique_paths(binding_paths) {
                    work.readers.entry(path).or_default().push(node);
                }
                work.bindings.insert(
                    node,
                    TextureBinding {
                        index,
                        occupant,
                        textures: *textures,
                        paths: binding_paths,
                    },
                );
            }
        }
        let changes = store
            .bundle_changes
            .subscribe_filtered(paths.clone(), |path| work.readers.contains_key(&path))?;
        let tree_changes = store
            .bundle_changes
            .subscribe_filtered(paths, |path| work.readers.contains_key(&path))?;
        let inputs = Arc::new(Self {
            changes,
            tree_changes,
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
        self.changes
            .any_pending(store, |path| work.readers.contains_key(&path))
    }

    pub(super) fn collect(&self, store: &DataStore, tree: &UiTree, mut visit: impl FnMut(usize)) {
        let work = self.work();
        self.changes.drain_paths(store, |path| {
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
        self.changes.inherit_pending(store, &previous.changes);
        self.tree_changes
            .inherit_pending(store, &previous.tree_changes);
        self.work()
            .pending
            .extend(previous.work().pending.iter().copied());
    }

    fn update(&self, store: &DataStore, node: NodeId, binding: Option<TextureBinding>) {
        let mut work = self.work();
        let before = work
            .bindings
            .remove(&node)
            .map_or([None; 3], |binding| binding.paths);
        let after = binding.as_ref().map_or([None; 3], |binding| binding.paths);
        for path in unique_paths(before).filter(|path| !after.contains(&Some(*path))) {
            if let std::collections::hash_map::Entry::Occupied(mut entry) = work.readers.entry(path)
            {
                let readers = entry.get_mut();
                if let Some(position) = readers.iter().position(|&reader| reader == node) {
                    readers.swap_remove(position);
                }
                if readers.is_empty() {
                    entry.remove();
                    self.changes.set_active(store, path, false);
                    self.tree_changes.set_active(store, path, false);
                }
            }
        }
        for path in unique_paths(after).filter(|path| !before.contains(&Some(*path))) {
            let readers = work.readers.entry(path).or_default();
            if readers.is_empty() {
                self.changes.set_active(store, path, true);
                self.tree_changes.set_active(store, path, true);
            }
            readers.push(node);
        }
        if let Some(binding) = binding {
            work.bindings.insert(node, binding);
        }
        work.pending.remove(&node);
    }

    fn flush(&self, tree: &mut UiTree, store: &DataStore, stats: &mut FlushStats) {
        let mut work = self.work();
        let suspended = work
            .owner
            .and_then(|owner| store.mount_changes(owner))
            .filter(|changes| changes.has_subtree_bindings());
        let TextureWork {
            readers,
            bindings,
            pending,
            ..
        } = &mut *work;
        self.tree_changes.drain_paths(store, |path| {
            pending.extend(readers.get(&path).into_iter().flatten().copied());
        });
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TextureSample {
    pub(super) asset: u32,
    pub(super) resolution: TextureResolution,
    published: bool,
    pub(super) direct: bool,
}

impl TextureSample {
    /// The explicit resource state supplied through the store.
    pub(super) fn published_resolution(self) -> Option<TextureResolution> {
        self.published.then_some(self.resolution)
    }
}

#[derive(Clone, Copy)]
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

#[derive(Clone, Copy, Default)]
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
    pub(super) fallback_color: Option<Color>,
}

impl NodeTextures {
    pub(super) fn is_empty(self) -> bool {
        self.primary.is_none() && self.fallback.is_none() && self.background.is_none()
    }

    fn paths(self, paths: &TexturePaths, store: &DataStore) -> [Option<PathId>; 3] {
        [
            self.primary.map(|(_, sample)| sample),
            self.fallback,
            self.background.map(|(sample, _)| sample),
        ]
        .map(|sample| paths.path(store, sample.filter(|sample| !sample.direct)?.asset))
    }
}

impl TextureBinding {
    fn refresh(&mut self, tree: &mut UiTree, store: &DataStore) -> bool {
        let node = self.occupant.node();
        let Some(current_kind) = tree.kind(node).cloned() else {
            return false;
        };
        let refresh = |sample: &mut TextureSample, path: PathId| {
            let before = *sample;
            let value = store
                .is_initialized(path)
                .then(|| store.public_value(path))
                .flatten();
            sample.resolution = texture_resolution(value);
            sample.published = value.is_some();
            *sample != before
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
            && let Some((_, sample)) = self.textures.primary
        {
            let texture = ready_texture(sample.resolution);
            let has_fallback = self
                .textures
                .fallback
                .and_then(|fb| ready_texture(fb.resolution))
                .is_some()
                || self.textures.fallback_color.is_some();
            let should_be_sprite =
                !self.textures.optional_sprite || sample.published || has_fallback;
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
            asset: id,
            resolution,
            published,
            direct: direct.is_some(),
        })
    }

    pub(super) fn publish_texture_sample(
        &mut self,
        index: usize,
        tree: &UiTree,
        store: &DataStore,
        textures: NodeTextures,
    ) {
        let node = self.bundle.nodes[index].node;
        if let Some(inputs) = &self.bundle.lifecycle.resources.texture_inputs {
            let paths = textures.paths(&self.bundle.pools.texture_paths, store);
            let binding = tree
                .occupant_id(node)
                .filter(|_| paths.iter().any(Option::is_some))
                .map(|occupant| TextureBinding {
                    index,
                    occupant,
                    textures,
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
            textures.fallback?
        } else if name == "bg-image" {
            textures.background?.0
        } else {
            let (prop, sample) = textures.primary?;
            super::style::property_matches(tag, prop.as_str(), &name).then_some(sample)?
        };
        crate::asset::binding_uri(
            store.resolve_path(self.bundle.pools.texture_paths.path(store, sample.asset)?)?,
        )
    }

    pub(crate) fn node_resource_status(&self, node: NodeId) -> Option<fret_core::ResourceStatus> {
        self.node_index(node)?;
        if let Some(inputs) = &self.bundle.lifecycle.resources.texture_inputs
            && let Some(binding) = inputs.work().bindings.get(&node)
        {
            return Some(binding.textures.primary?.1.resolution.status());
        }
        Some(
            self.bundle
                .lifecycle
                .tables
                .published_textures
                .get(&node)?
                .primary?
                .1
                .resolution
                .status(),
        )
    }
}
