use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, MutexGuard, PoisonError},
};

use fret_core::{
    Direction, NodeId, OccupantId, RemovalCursor, SeatId, ShortcutPlatform, UiTree,
    layout::LayoutDirection,
};
use fret_loader::{
    OP_LOAD_CONTAINER, OP_LOAD_CONTEXT, OP_LOAD_EXTERN, OP_LOAD_I18N, OP_LOAD_PARAM,
    OP_LOAD_PSEUDO_STATE, OP_LOAD_STATE, OP_LOAD_TOKEN, TY_LENGTH_ID, TY_SIZE_SPEC_ID,
    schema::{BuiltinProp, ENV_SHORTCUT_USES_COMMAND_SLOT},
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::{
    BundleError, DataStore, FretBundle, ModLayer, MountedBundle, Property, pools::Address, ports,
    queries, rom, style, style::PropKey, typography, vm,
};
use crate::{PathId, SurfaceEnvironment, store::bundle_changes::Subscription};

const SHORTCUT_PLATFORM_TOKEN: Address = (1, ENV_SHORTCUT_USES_COMMAND_SLOT);

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Features(u16);

impl Features {
    pub(super) const DISABLED: u16 = 1;
    pub(super) const INVALID: u16 = 2;
    pub(super) const SKIN: u16 = 4;
    pub(super) const PORTAL: u16 = 8;
    pub(super) const FOCUS_REQUEST: u16 = 16;
    pub(super) const MOTION: u16 = 32;
    pub(super) const COMMAND_CONTEXT: u16 = 64;
    pub(super) const FOCUS_POLICY: u16 = 128;

    pub(super) const HUD_SCALE: u16 = 256;
    pub(super) const SPLIT: u16 = 512;
    pub(super) const TYPOGRAPHY: u16 = 1024;
    pub(super) const TEXT_LEAF: u16 = 2048;
    pub(super) const DIRECTION: u16 = 4096;
    pub(super) const CONTROL: u16 = 8192;
    pub(super) const SEEDED_FOREGROUND: u16 = 16384;
    // Only a spawn proves that this plan's resting style is installed. This
    // proof is never part of ownership transferred on relink or reload.
    pub(super) const SEEDED_STYLE: u16 = 32768;
    const PUBLISHED: u16 =
        Self::SPLIT | Self::TYPOGRAPHY | Self::TEXT_LEAF | Self::SEEDED_FOREGROUND;

    pub(super) fn take_seeded_style(&mut self) -> bool {
        if !self.has(Self::SEEDED_STYLE) {
            return false;
        }
        self.0 &= !Self::SEEDED_STYLE;
        true
    }

    pub(super) fn published(self) -> u16 {
        self.0 & Self::PUBLISHED
    }

    pub(super) fn set_published(&mut self, mask: u16) {
        self.0 = (self.0 & !(Self::PUBLISHED | Self::SEEDED_STYLE)) | (mask & Self::PUBLISHED);
    }

    pub(super) fn set_admitted(&mut self, mask: u16) {
        self.set_published(mask);
        self.0 |= mask & Self::SEEDED_STYLE;
    }

    pub(super) fn relink(&mut self, props: &[Property]) {
        let published = self.published();
        *self = Self::read(props);
        self.set_published(published);
    }

    pub(super) fn read(props: &[Property]) -> Self {
        use BuiltinProp::*;
        let mut features = 0;
        for prop in props {
            features |= match prop.binding.key {
                PropKey::Builtin(Disabled | ReadOnly | Readonly | Selected | Checked) => {
                    Self::DISABLED
                }
                PropKey::Builtin(
                    Key | ItemKey | Value | TabIndex | Focusable | FocusMode | Selectable,
                ) => Self::CONTROL,
                PropKey::Builtin(AriaInvalid | A11yInvalid) => Self::INVALID,
                PropKey::Builtin(Direction) => Self::DIRECTION,
                PropKey::Builtin(HudScale) => Self::HUD_SCALE,
                PropKey::Builtin(Skin) => Self::SKIN,
                PropKey::Portal => Self::PORTAL,
                PropKey::Focus => Self::FOCUS_REQUEST,
                PropKey::FocusScope => Self::FOCUS_POLICY,
                PropKey::Transition | PropKey::Animation | PropKey::Flip => Self::MOTION,
                PropKey::CommandContext => Self::COMMAND_CONTEXT,
                _ => 0,
            };
        }
        Self(features)
    }

    pub(super) fn has(self, mask: u16) -> bool {
        self.0 & mask != 0
    }
}

impl MountedBundle {
    // Drain the old subscriptions while their target ordinals still name the live slots.
    pub(super) fn collect_pending_invalidation(&mut self, tree: &mut UiTree, store: &DataStore) {
        if let Some(mut dirty) = self.bundle.lifecycle.invalidation.take() {
            dirty.collect(self, store, tree);
            dirty.collect_effects(self, tree);
            self.bundle
                .lifecycle
                .queries
                .collect_matches(tree, &mut dirty);
            self.bundle.lifecycle.invalidation = Some(dirty);
        }
    }

    fn skin_ids(&self, dag: u32) -> SmallVec<[u32; 4]> {
        use crate::runtime::bundle::ConstantValue::Bits;
        use fret_loader::{OP_CONST_SCALAR, TY_U64_ID};

        let bundle = &self.bundle.program;
        let Some(dag) = bundle.dag(dag) else {
            return SmallVec::new();
        };
        // The compiler encodes every admitted skin choice as a literal skin ID.
        dag.ops
            .as_chunks::<8>()
            .0
            .iter()
            .filter_map(|&[op, _, lo, hi, ..]| {
                if op != OP_CONST_SCALAR {
                    return None;
                }
                let constant =
                    bundle.constant(dag.const_base + u32::from(u16::from_le_bytes([lo, hi])))?;
                let (TY_U64_ID, Bits(bits)) = (constant.ty, constant.value) else {
                    return None;
                };
                u32::try_from(bits).ok()
            })
            .collect()
    }

    fn skin_owners(
        &self,
        mut skins: SmallVec<[u32; 4]>,
    ) -> impl Iterator<Item = (&rom::Skin, &rom::Owner)> {
        let mut seen = SmallVec::<[_; 4]>::new();
        std::iter::from_fn(move || {
            while let Some(id) = skins.pop() {
                let Some(skin) = self.bundle.rom.skins.get(&id) else {
                    continue;
                };
                if seen.contains(&id) {
                    continue;
                }
                seen.push(id);
                let owner = &self.bundle.rom.owners[&skin.owner];
                skins.extend(owner.records.iter().filter_map(|record| {
                    match (record.tag, owner.payload(record)) {
                        (rom::SKIN_SPREAD, [id]) => Some(*id),
                        _ => None,
                    }
                }));
                return Some((skin, owner));
            }
            None
        })
    }

    /// Does any reachable selector target any part?
    pub(super) fn skin_has_any_part(&self, dag: u32) -> bool {
        self.skin_owners(self.skin_ids(dag)).any(|(_, owner)| {
            owner
                .records
                .iter()
                .any(|r| r.tag == fret_loader::RomRecordTag::PartSkin)
        })
    }

    /// Does any reachable selector target the named part?
    pub(super) fn skin_has_part(&self, dag: u32, name: u32) -> bool {
        self.skin_owners(self.skin_ids(dag)).any(|(_, owner)| {
            owner
                .records
                .iter()
                .any(|r| r.tag == fret_loader::RomRecordTag::PartSkin && r.symbol == name)
        })
    }

    pub(super) fn skin_binds_media(&self, dag: u32) -> bool {
        self.skin_owners(self.skin_ids(dag)).any(|(_, owner)| {
            owner.bindings.iter().any(|binding| {
                matches!(
                    binding.key,
                    PropKey::Builtin(BuiltinProp::BgImage | BuiltinProp::Icon)
                )
            })
        })
    }
}

#[derive(Default)]
struct OrderedBits {
    levels: Vec<Vec<u64>>,
}

impl OrderedBits {
    fn new(count: usize) -> Self {
        let mut levels = Vec::new();
        let mut words = count.div_ceil(64);
        while words != 0 {
            levels.push(vec![0; words]);
            if words == 1 {
                break;
            }
            words = words.div_ceil(64);
        }
        Self { levels }
    }

    fn insert(&mut self, mut index: usize) {
        for words in &mut self.levels {
            let mask = 1u64 << (index % 64);
            index /= 64;
            let word = &mut words[index];
            let occupied = *word != 0;
            *word |= mask;
            if occupied {
                break;
            }
        }
    }

    fn first(&self, level: usize, start: usize) -> Option<usize> {
        let words = self.levels.get(level)?;
        let word = start / 64;
        let suffix = *words.get(word)? & (u64::MAX << (start % 64));
        if suffix != 0 {
            return Some(word * 64 + suffix.trailing_zeros() as usize);
        }
        let word = self.first(level + 1, word + 1)?;
        Some(word * 64 + words[word].trailing_zeros() as usize)
    }

    fn pop_from(&mut self, start: usize) -> Option<usize> {
        let result = self.first(0, start)?;
        self.remove(result);
        Some(result)
    }

    fn remove(&mut self, mut index: usize) {
        for words in &mut self.levels {
            let mask = 1u64 << (index % 64);
            index /= 64;
            words[index] &= !mask;
            if words[index] != 0 {
                break;
            }
        }
    }

    fn grow(&mut self, count: usize) {
        let mut words = count.div_ceil(64);
        let mut level = 0;
        while words > 0 {
            if level == self.levels.len() {
                let occupied = level > 0 && self.levels[level - 1][0] != 0;
                self.levels.push(vec![u64::from(occupied)]);
            }
            words = words.max(self.levels[level].len());
            self.levels[level].resize(words, 0);
            if words == 1 {
                break;
            }
            words = words.div_ceil(64);
            level += 1;
        }
    }
}

// A percentage on a size is resolved by layout. The general dependency
// walker also covers text properties, where the percentage follows the font.
pub(super) fn unit_mask(
    bundle: &FretBundle,
    base: u32,
    op: &[u8; 8],
    ty: u16,
    layout_size: bool,
) -> u8 {
    if !matches!(
        ty & !fret_loader::NULLABLE_TYPE_BIT,
        TY_LENGTH_ID | TY_SIZE_SPEC_ID
    ) {
        return 0;
    }
    match op[0] {
        fret_loader::OP_CONST_SCALAR => {
            let constant = base + u32::from(u16::from_le_bytes([op[2], op[3]]));
            match bundle.constant(constant).map(|value| value.value) {
                Some(crate::runtime::bundle::ConstantValue::Bits(bits)) => {
                    if ty == TY_SIZE_SPEC_ID && matches!(bits >> 32, 0..=2 | 7 | 8)
                        || layout_size && bits >> 32 == u64::from(vm::LengthUnit::Percent.tag())
                    {
                        0
                    } else {
                        length_units(bits)
                    }
                }
                _ => ALL_UNITS,
            }
        }
        fret_loader::OP_PURE_ARITH
            if !layout_size && u16::from_le_bytes([op[6], op[7]]) == fret_loader::ARITH_PCT =>
        {
            FONT
        }
        fret_loader::OP_CONSTRUCT_SIZE
        | fret_loader::OP_PURE_ARITH
        | fret_loader::OP_PHI_MERGE
        | fret_loader::OP_SELECT
        | fret_loader::OP_PURE_CLAMP
        | fret_loader::OP_UNWRAP_OPT
        | OP_LOAD_CONTAINER => 0,
        // Builtins have their own lanes. User lengths follow the
        // current cascade, which may change units between flushes.
        OP_LOAD_TOKEN => 0,
        _ => ALL_UNITS,
    }
}

type Watches = SmallVec<[(crate::KeyedTableId, u64, u64); 2]>;

fn watch(watches: &mut Watches, id: crate::KeyedTableId, revision: u64, bucket: u64) {
    if let Some((_, _, mask)) = watches.iter_mut().find(|w| w.0 == id) {
        *mask |= bucket;
    } else {
        watches.push((id, revision, bucket));
    }
}

// VM callbacks borrow inputs immutably. Scope the collector to this synchronous
// evaluation so concurrent readers cannot overwrite one another's dependencies.
struct ActiveCapture {
    owner: (super::TreeId, NodeId),
    watches: Watches,
}

thread_local! {
    static ACTIVE_CAPTURE: std::cell::RefCell<Option<ActiveCapture>> = const { std::cell::RefCell::new(None) };
}

pub(super) struct KeyedCapture<'a> {
    destination: &'a mut Watches,
    spare: &'a mut Watches,
    outer: Option<ActiveCapture>,
    // A capture must end on the thread that began it.
    local: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl<'a> KeyedCapture<'a> {
    fn begin(mount: &MountedBundle, destination: &'a mut Watches, spare: &'a mut Watches) -> Self {
        let mut watches = std::mem::take(spare);
        watches.clear();
        let outer = ACTIVE_CAPTURE.replace(Some(ActiveCapture {
            owner: (mount.host.tree, mount.bundle.root),
            watches,
        }));
        Self {
            destination,
            spare,
            outer,
            local: std::marker::PhantomData,
        }
    }

    pub(super) fn record(
        mount: &MountedBundle,
        id: crate::KeyedTableId,
        revision: u64,
        bucket: u64,
    ) {
        ACTIVE_CAPTURE.with_borrow_mut(|current| {
            if let Some(active) = current
                && active.owner == (mount.host.tree, mount.bundle.root)
            {
                watch(&mut active.watches, id, revision, bucket);
            }
        });
    }
}

impl Drop for KeyedCapture<'_> {
    fn drop(&mut self) {
        // Restore nested evaluation even on early returns or unwinding.
        if let Some(active) = ACTIVE_CAPTURE.replace(self.outer.take()) {
            *self.spare = active.watches;
            if !std::thread::panicking() {
                self.destination.clear();
                self.destination.extend_from_slice(self.spare);
            }
        }
    }
}

#[cfg(all(test, feature = "source"))]
#[test]
fn nested_capture_restores_outer_watches_and_preserves_failed_target() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = FretBundle::compile_single_module("@fret(1)\nexport component Main() { row }")
        .unwrap()
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let tables = [(); 4].map(|_| store.create_keyed_table());
    let (mut outer, mut inner) = (KeyedReaders::default(), KeyedReaders::default());
    outer.targets.insert(Target::node(0), Watches::new());
    inner
        .targets
        .insert(Target::node(1), smallvec::smallvec![(tables[1], 2, 4)]);
    {
        let _outer = outer.capture(&mount, Target::node(0)).unwrap();
        KeyedCapture::record(&mount, tables[0], 1, 1);
        let failed = catch_unwind(AssertUnwindSafe(|| {
            let _inner = inner.capture(&mount, Target::node(1)).unwrap();
            KeyedCapture::record(&mount, tables[2], 3, 2);
            panic!("interrupted projection");
        }));
        assert!(failed.is_err());
        KeyedCapture::record(&mount, tables[0], 1, 8);
    }
    assert_eq!(&outer.targets[&Target::node(0)][..], &[(tables[0], 1, 9)]);
    assert_eq!(&inner.targets[&Target::node(1)][..], &[(tables[1], 2, 4)]);
    assert!(ACTIVE_CAPTURE.with_borrow(Option::is_none));
    let mut evaluate = || {
        let _outer = outer.capture(&mount, Target::node(0)).unwrap();
        for table in tables {
            KeyedCapture::record(&mount, table, 1, 1);
            let _inner = inner.capture(&mount, Target::node(1)).unwrap();
            KeyedCapture::record(&mount, table, 2, 4);
        }
    };
    evaluate();
    let measured = allocation_counter::measure(|| {
        for _ in 0..16 {
            evaluate();
        }
    });
    assert_eq!(measured.bytes_total, 0, "{measured:?}");
    assert_eq!(outer.targets[&Target::node(0)].len(), tables.len());
    assert_eq!(&inner.targets[&Target::node(1)][..], &[(tables[3], 2, 4)]);
}

#[derive(Default)]
struct KeyedReaders {
    epoch: u64,
    spare: Watches,
    unseeded: Edges,
    targets: FxHashMap<Target, Watches>,
    // Each slot owns its target buffers through stable ordinals. The same
    // inline watches serve both ordinary invalidation and row recycling.
    rows: FxHashMap<usize, Edges>,
}
impl KeyedReaders {
    fn index_rows(&mut self, mount: &MountedBundle, steps: &super::Slots<ports::ValueStep>) {
        if self.targets.is_empty() {
            return;
        }
        for &target in self.targets.keys() {
            let index = target.index();
            let frame = match target.kind() {
                TargetKind::Value => steps[index].target.0,
                TargetKind::Node | TargetKind::Query => {
                    mount.bundle.nodes.get(index).map(|node| node.instance)
                }
                TargetKind::Structure => unreachable!("structural readers have a separate queue"),
            };
            if let Some(frame) = frame {
                Self::index_target(&mut self.rows, mount, frame, target);
            }
        }
    }

    fn index_target(
        rows: &mut FxHashMap<usize, Edges>,
        mount: &MountedBundle,
        frame: usize,
        target: Target,
    ) {
        // Each virtual row parks and reactivates every frame in its range,
        // including component calls with no loop inputs of their own.
        if std::iter::successors(Some(frame), |&i| {
            mount.bundle.instances[i].caller.map(|(parent, _)| parent)
        })
        .any(|i| mount.bundle.instances[i].loop_inputs.is_some())
        {
            rows.entry(frame).or_default().push(target);
        }
    }

    fn collect(&mut self, store: &DataStore, mut mark: impl FnMut(Target)) {
        for target in std::mem::take(&mut self.unseeded).values {
            mark(target);
        }
        if self.epoch == store.keyed_table_epoch() {
            return;
        }
        self.epoch = store.keyed_table_epoch();
        for (&target, watches) in &mut self.targets {
            for (table, synced, mask) in watches {
                if store.keyed_table_dirty_buckets_since(*table, *synced) & *mask != 0 {
                    mark(target);
                    break;
                }
                if let Some(revision) = store.keyed_table_revision(*table) {
                    *synced = revision;
                }
            }
        }
    }
    fn capture(&mut self, mount: &MountedBundle, target: Target) -> Option<KeyedCapture<'_>> {
        Some(KeyedCapture::begin(
            mount,
            self.targets.get_mut(&target)?,
            &mut self.spare,
        ))
    }
}

// Edges keep one word regardless of the high-water marks of the other queues.
// Branch probes use the same linker with a separate structural queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Target(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetKind {
    Value,
    Node,
    Query,
    Structure,
}

impl Target {
    const SHIFT: u32 = 30;
    const MASK: u32 = (1 << Self::SHIFT) - 1;

    fn new(kind: TargetKind, index: usize) -> Self {
        assert!(index <= Self::MASK as usize, "invalidation slot overflow");
        Self((kind as u32) << Self::SHIFT | index as u32)
    }

    fn value(index: usize) -> Self {
        Self::new(TargetKind::Value, index)
    }
    fn node(index: usize) -> Self {
        Self::new(TargetKind::Node, index)
    }
    fn query(index: usize) -> Self {
        Self::new(TargetKind::Query, index)
    }
    fn structure(index: usize) -> Self {
        Self::new(TargetKind::Structure, index)
    }

    fn kind(self) -> TargetKind {
        match self.0 >> Self::SHIFT {
            0 => TargetKind::Value,
            1 => TargetKind::Node,
            2 => TargetKind::Query,
            _ => TargetKind::Structure,
        }
    }

    fn index(self) -> usize {
        (self.0 & Self::MASK) as usize
    }
}

type Edges = EdgeSet<Target>;

// Keep tiny fan-outs inline. Wide lists also index the position of each
// reader so removing a row never scans the remaining subscribers.
#[derive(Clone)]
pub(super) struct EdgeSet<T> {
    values: SmallVec<[T; 2]>,
    positions: Option<Box<FxHashMap<T, usize>>>,
}
impl<T> Default for EdgeSet<T> {
    fn default() -> Self {
        Self {
            values: SmallVec::new(),
            positions: None,
        }
    }
}
impl<T> std::ops::Deref for EdgeSet<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.values
    }
}
impl<'a, T> IntoIterator for &'a EdgeSet<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.values.iter()
    }
}
impl<T: Copy + Eq + std::hash::Hash> EdgeSet<T> {
    fn new() -> Self {
        Self::default()
    }
    pub(super) fn clear(&mut self) {
        self.values.clear();
        if let Some(positions) = &mut self.positions {
            positions.clear();
        }
    }
    pub(super) fn push(&mut self, value: T) {
        if let Some(positions) = &mut self.positions {
            let std::collections::hash_map::Entry::Vacant(slot) = positions.entry(value) else {
                return;
            };
            slot.insert(self.values.len());
        } else if self.values.contains(&value) {
            return;
        }
        self.values.push(value);
        if self.values.len() == 16 && self.positions.is_none() {
            self.positions = Some(Box::new(
                self.values
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(i, v)| (v, i))
                    .collect(),
            ));
        }
    }
    pub(super) fn remove(&mut self, value: T) {
        let index = match &mut self.positions {
            Some(positions) => positions.remove(&value),
            None => self.values.iter().position(|v| *v == value),
        };
        if let Some(index) = index {
            self.values.swap_remove(index);
            if let Some(positions) = &mut self.positions
                && let Some(&moved) = self.values.get(index)
            {
                positions.insert(moved, index);
            }
        }
    }
    fn patch(&mut self, delta: &Self, add: bool) {
        if add && delta.len() >= 16 {
            if self.values.is_empty() {
                self.values.reserve_exact(delta.len());
            } else {
                self.values.reserve(delta.len());
            }
            if let Some(positions) = &mut self.positions {
                positions.reserve(delta.len());
            }
        }
        for &v in delta {
            if add { self.push(v) } else { self.remove(v) }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TokenReader {
    original: Address,
    scope: Option<usize>,
    target: Target,
}

#[derive(Default)]
struct Readers {
    keyed: KeyedReaders,
    paths: FxHashMap<PathId, Edges>,
    token_units: FxHashMap<(Address, Option<usize>), Edges>,
    units: [Edges; 4],
    environment_tokens: FxHashMap<Address, Edges>,
    contrast_preference: Edges,
    motion_preference: Edges,
    transparency_preference: Edges,
    surface_motion: Edges,
    theme: FxHashMap<usize, Edges>,
    scale: FxHashMap<usize, Edges>,
    tokens: Edges,
    token_readers: FxHashMap<Address, EdgeSet<TokenReader>>,
    direction: FxHashMap<NodeId, Edges>,
    layout: FxHashMap<usize, Edges>,
    locale: Edges,
    prompts: Edges,
    materials: Edges,
    handles: Edges,
    direction_writers: FxHashSet<usize>,
    pseudo: FxHashMap<NodeId, Edges>,
    editor_readers: FxHashMap<NodeId, Edges>,
    outputs: FxHashMap<usize, Edges>,
    parameters: FxHashMap<(usize, u16), Edges>,
}

const WIDTH: u8 = 1;
const HEIGHT: u8 = 2;
const DENSITY: u8 = 4;
const FONT: u8 = 8;
pub(super) const ALL_UNITS: u8 = WIDTH | HEIGHT | DENSITY | FONT;

pub(super) fn length_units(bits: u64) -> u8 {
    use vm::LengthUnit::*;
    vm::LengthValue::from_bits(bits).map_or(ALL_UNITS, |length| {
        length.terms().fold(0, |mask, (unit, _)| {
            mask | match unit {
                Px => 0,
                Vw => WIDTH,
                Vh => HEIGHT,
                Vmin | Vmax => WIDTH | HEIGHT,
                Dp => DENSITY,
                Rem | Percent => FONT,
            }
        })
    })
}

impl Readers {
    fn patch(&mut self, delta: &mut Readers, add: bool) {
        fn patch_map<K: Eq + std::hash::Hash + Copy, T: Copy + Eq + std::hash::Hash>(
            live: &mut FxHashMap<K, EdgeSet<T>>,
            delta: &mut FxHashMap<K, EdgeSet<T>>,
            add: bool,
        ) {
            for (key, edges) in delta.drain() {
                use std::collections::hash_map::Entry;
                match live.entry(key) {
                    Entry::Vacant(slot) if add && !edges.is_empty() => {
                        slot.insert(edges);
                    }
                    Entry::Occupied(mut slot) => {
                        slot.get_mut().patch(&edges, add);
                        if slot.get().is_empty() {
                            slot.remove();
                        }
                    }
                    Entry::Vacant(_) => {}
                }
            }
        }
        patch_map(&mut self.paths, &mut delta.paths, add);
        let live = self;
        if add {
            live.keyed.targets.extend(delta.keyed.targets.drain());
            live.keyed.unseeded.patch(&delta.keyed.unseeded, true);
        } else {
            for (t, _) in delta.keyed.targets.drain() {
                live.keyed.targets.remove(&t);
                live.keyed.unseeded.remove(t);
            }
        }
        delta.keyed.unseeded.clear();
        for index in delta.direction_writers.drain() {
            if add {
                live.direction_writers.insert(index);
            } else {
                live.direction_writers.remove(&index);
            }
        }
        fn patch_list(live: &mut Edges, delta: &mut Edges, add: bool) {
            live.patch(delta, add);
            delta.clear();
        }
        for (old, new) in live.units.iter_mut().zip(&mut delta.units) {
            patch_list(old, new, add);
        }
        macro_rules! edges {($($name:ident),*)=>{$(patch_list(&mut live.$name,&mut delta.$name,add);)*}}
        macro_rules! maps {($($name:ident),*)=>{$(patch_map(&mut live.$name,&mut delta.$name,add);)*}}
        edges!(
            contrast_preference,
            motion_preference,
            transparency_preference,
            surface_motion,
            tokens,
            locale,
            prompts,
            materials,
            handles
        );
        maps!(
            outputs,
            token_units,
            environment_tokens,
            theme,
            scale,
            token_readers,
            direction,
            layout,
            pseudo,
            editor_readers,
            parameters
        );
    }

    fn add_units(&mut self, mask: u8, target: Target) {
        for (index, edges) in self.units.iter_mut().enumerate() {
            if mask & (1 << index) != 0 {
                push(edges, target);
            }
        }
    }

    fn environment_changed(
        &self,
        before: Option<SurfaceEnvironment>,
        after: Option<SurfaceEnvironment>,
        mut mark: impl FnMut(&[Target]),
    ) -> u8 {
        let mut changed = 0;
        if reduced_transparency(before) != reduced_transparency(after) {
            mark(&self.transparency_preference);
        }
        let unit_values = |env| {
            let (view, density) = queries::query_units(env);
            [
                view.size()[0],
                view.size()[1],
                density,
                view.root_font_size(),
            ]
        };
        let old = unit_values(before);
        let new = unit_values(after);
        let viewport_presence_changed = before.is_some() != after.is_some();
        for (index, edges) in self.units.iter().enumerate() {
            if old[index] != new[index]
                || index < 2 && viewport_presence_changed
                || index == 3 && before.map(|env| env.font_scale) != after.map(|env| env.font_scale)
            {
                changed |= 1 << index;
                mark(edges);
            }
        }
        for (&(schema, slot), edges) in &self.environment_tokens {
            let value = |env| crate::environment::builtin_token(env, schema, slot, false, false);
            if value(before) != value(after)
                || matches!((schema, slot), (0, 4 | 5))
                    && crate::environment::builtin_token(before, schema, slot, true, false)
                        != crate::environment::builtin_token(after, schema, slot, true, false)
            {
                mark(edges);
            }
        }
        changed
    }

    fn surface_changed(
        &self,
        mount: &MountedBundle,
        before: Option<SurfaceEnvironment>,
        after: Option<SurfaceEnvironment>,
        mut mark: impl FnMut(&[Target]),
    ) {
        if before == after {
            return;
        }
        let changed = self.environment_changed(before, after, &mut mark);
        if changed == 0 {
            return;
        }
        // Resolve once per lexical scope and address, including patches that
        // change a token from px to a surface-relative unit without relinking.
        for (&(mut address, scope), edges) in &self.token_units {
            if let Some((value, _, pools)) =
                mount.cascaded_token(mount.style_image(), scope, &mut address)
                && let Some(token) = value.packed()
                && pools.token_units(token) & changed != 0
            {
                mark(edges);
            }
        }
    }

    fn has_environment(&self) -> bool {
        !self.token_units.is_empty()
            || self.units.iter().any(|edges| !edges.is_empty())
            || !self.environment_tokens.is_empty()
    }
}

fn environment_without_preferences(
    environment: Option<SurfaceEnvironment>,
) -> Option<SurfaceEnvironment> {
    environment.map(|mut environment| {
        environment.high_contrast = false;
        environment.reduced_motion = None;
        environment.reduced_transparency = false;
        environment
    })
}

fn high_contrast(environment: Option<SurfaceEnvironment>) -> bool {
    environment.is_some_and(|environment| environment.high_contrast)
}

fn reduced_transparency(environment: Option<SurfaceEnvironment>) -> bool {
    environment.is_some_and(|environment| environment.reduced_transparency)
}

fn reduced_motion(environment: Option<SurfaceEnvironment>) -> Option<bool> {
    environment.and_then(|environment| environment.reduced_motion)
}

// Capture the deduplicated forward edges once, before paths become subscription
// ordinals. Ordinals can move on swap_remove, so owners always retain PathId.
// Keep the two directions of each registration in the same declaration.
macro_rules! registrations {
    (lists { $($list:ident: $flag:ident),* } maps { $($map:ident: $source:ident($key:ty)),* }) => {
        #[derive(Clone, Copy)]
        #[cfg_attr(test, derive(Debug, PartialEq, Eq))]
        enum Source {
            $($flag,)*
            $($source($key),)*
            Path(PathId),
            Direction(NodeId),
            Unit(usize),
            Token(Address, Address, Option<usize>),
        }

        impl Registrations {
            fn index(&mut self, readers: &Readers) {
                for &i in &readers.direction_writers {
                    self.mark(Target::node(i), NodeLinks::DIRECTION);
                }
                for &target in readers.keyed.targets.keys() {
                    self.mark(target, NodeLinks::KEYED);
                }
                $(for &target in &readers.$list {
                    self.register(target, Source::$flag);
                })*
                $(for (&key, edges) in &readers.$map {
                    for &target in edges {
                        self.register(target, Source::$source(key));
                    }
                })*
                for (&path, edges) in &readers.paths {
                    for &target in edges { self.register(target, Source::Path(path)); }
                }
                for (&id, edges) in &readers.direction {
                    for &target in edges { self.register(target, Source::Direction(id)); }
                }
                for (unit, edges) in readers.units.iter().enumerate() {
                    for &target in edges {
                        self.register(target, Source::Unit(unit));
                    }
                }
                for (&key, edges) in &readers.token_readers {
                    for &TokenReader { original, scope, target } in edges {
                        self.register(target, Source::Token(key, original, scope));
                    }
                }
            }
        }

        impl Invalidation {
            fn unlink_target(&mut self, mount: &MountedBundle, tree: &UiTree, store: &mut DataStore, target: Target) {
                #[cfg(test)]
                if matches!(target.kind(), TargetKind::Node | TargetKind::Query) {
                    self.registrations.probes += 1;
                }
                let mut cursor = if target.kind() == TargetKind::Node {
                    let head = std::mem::replace(&mut self.registrations.node_heads[target.index()], NO_EDGE);
                    debug_assert_ne!(head, NO_EDGE);
                    Some(head)
                } else {
                    self.registrations.edges.heads.remove(&target)
                };
                while let Some(source) = self.registrations.edges.pop(&mut cursor) {
                    #[cfg(test)]
                    { self.registrations.released += 1; }
                    match source {
                        Source::Path(path) => {
                            if let Some(i) = self.subscription.as_ref().and_then(|s| s.index(path)) {
                                self.path_readers[i].remove(target);
                                if self.path_readers[i].is_empty() {
                                    self.remove_unused_path(mount, store, path);
                                }
                            }
                        }
                        Source::Direction(id) => {
                            if remove_edge(&mut self.readers.direction, id, target) {
                                self.direction.remove(tree, id);
                            }
                        }
                        Source::Unit(i) => self.readers.units[i].remove(target),
                        Source::Token(key, original, scope) => {
                            remove_edge(&mut self.readers.token_readers, key, TokenReader { original, scope, target });
                        }
                        $(Source::$flag => self.readers.$list.remove(target),)*
                        $(Source::$source(key) => { remove_edge(&mut self.readers.$map, key, target); })*
                    }
                }
            }
        }
    }
}

registrations! {
    lists {
        contrast_preference: Contrast, motion_preference: Motion,
        transparency_preference: Transparency, surface_motion: SurfaceMotion,
        tokens: Tokens, locale: Locale, prompts: Prompts, materials: Materials, handles: Handles
    }
    maps {
        outputs: Output(usize), token_units: TokenUnit((Address, Option<usize>)),
        environment_tokens: Environment(Address), theme: Theme(usize), scale: Scale(usize),
        layout: Layout(usize), pseudo: Pseudo(NodeId), editor_readers: Editor(NodeId),
        parameters: Parameter((usize, u16))
    }
}

fn remove_edge<K: Copy + Eq + std::hash::Hash, T: Copy + Eq + std::hash::Hash>(
    map: &mut FxHashMap<K, EdgeSet<T>>,
    key: K,
    value: T,
) -> bool {
    if let Some(edges) = map.get_mut(&key) {
        edges.remove(value);
        if edges.is_empty() {
            map.remove(&key);
            return true;
        }
    }
    false
}

// Empty owners cost no storage. Vacant slots form a second intrusive list,
// keeping the arena bounded by peak simultaneous fan-out across row churn.
#[derive(Default)]
struct Registrations {
    nodes: Vec<NodeLinks>,
    // Ordinary node targets dominate structural images. Index their intrusive
    // lists by the same ordinal as work bits, leaving sparse targets hashed.
    node_heads: Vec<u32>,
    unindexed_controls: bool,
    #[cfg(test)]
    probes: usize,
    edges: OwnedSlots<Target, Source>,
    values: OwnedSlots<usize, usize>,
    controls: OwnedSlots<NodeId, (PathId, smol_str::SmolStr)>,
    #[cfg(test)]
    released: usize,
}

const NO_EDGE: u32 = u32::MAX;

struct OwnedSlots<K, V> {
    heads: FxHashMap<K, u32>,
    slots: Vec<(Option<V>, Option<u32>)>,
    vacant: Option<u32>,
}

impl<K, V> Default for OwnedSlots<K, V> {
    fn default() -> Self {
        Self {
            heads: FxHashMap::default(),
            slots: Vec::new(),
            vacant: None,
        }
    }
}

impl<K: Eq + std::hash::Hash, V> OwnedSlots<K, V> {
    fn allocate(&mut self) -> u32 {
        if let Some(i) = self.vacant {
            self.vacant = self.slots[i as usize].1;
            i
        } else {
            assert!(
                self.slots.len() < NO_EDGE as usize,
                "registration slot overflow"
            );
            self.slots.push((None, None));
            (self.slots.len() - 1) as u32
        }
    }

    fn push(&mut self, key: K, value: V) {
        let index = self.allocate();
        self.slots[index as usize] = (Some(value), self.heads.insert(key, index));
    }

    fn pop(&mut self, cursor: &mut Option<u32>) -> Option<V> {
        let index = cursor.take()?;
        let (value, next) = &mut self.slots[index as usize];
        *cursor = std::mem::replace(next, self.vacant.replace(index));
        value.take()
    }
}

// One byte per participating ordinal. Membership comes from the actual
// forward edges, including implicit scale/query and keyed-only watches.
#[derive(Clone, Copy, Default)]
struct NodeLinks(u8);

impl NodeLinks {
    const EDGE: u8 = 1;
    const KEYED: u8 = 2;
    const DIRECTION: u8 = 16;
    const CONTROL: u8 = 32;

    fn mask(target: Target, bit: u8) -> u8 {
        match target.kind() {
            TargetKind::Node => bit,
            TargetKind::Query => bit << 2,
            TargetKind::Value | TargetKind::Structure => 0,
        }
    }
}

impl Registrations {
    fn mark(&mut self, target: Target, bit: u8) {
        let mask = NodeLinks::mask(target, bit);
        if mask != 0 {
            let i = target.index();
            if i >= self.nodes.len() {
                self.nodes.resize(i + 1, NodeLinks::default());
            }
            self.nodes[i].0 |= mask;
        }
    }

    fn register(&mut self, target: Target, source: Source) {
        self.mark(target, NodeLinks::EDGE);
        if target.kind() != TargetKind::Node {
            self.edges.push(target, source);
            return;
        }
        let i = target.index();
        if self.node_heads.len() <= i {
            self.node_heads.resize(i + 1, NO_EDGE);
        }
        let index = self.edges.allocate();
        let previous = std::mem::replace(&mut self.node_heads[i], index);
        self.edges.slots[index as usize] =
            (Some(source), (previous != NO_EDGE).then_some(previous));
    }

    #[cfg(all(test, feature = "source"))]
    fn edge_heads(&self) -> FxHashMap<Target, u32> {
        let mut heads = self.edges.heads.clone();
        for (i, &head) in self.node_heads.iter().enumerate() {
            if head != NO_EDGE {
                assert!(heads.insert(Target::node(i), head).is_none());
            }
        }
        heads
    }

    fn value(&mut self, index: usize, step: ports::ValueStep) {
        if let Some(frame) = step.target.0 {
            self.values.push(frame, index);
        }
    }

    fn controls(
        &mut self,
        mount: &MountedBundle,
        readers: &FxHashMap<PathId, BTreeSet<(NodeId, smol_str::SmolStr)>>,
    ) {
        for (&path, bindings) in readers {
            for (node, key) in bindings {
                if let Some(i) = mount.node_index(*node) {
                    self.mark(Target::node(i), NodeLinks::CONTROL);
                } else {
                    // A staging index can be incomplete until publication.
                    self.unindexed_controls = true;
                }
                self.controls.push(*node, (path, key.clone()));
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    static LINKED_INPUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LINKED_PROPERTIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Image-local operations contain no frame paths, mount IDs or live ordinals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DisplayDependency {
    Property(u16),
    Input(u8, u16),
    Units(u8),
}

struct Link<'a> {
    store: Option<&'a DataStore>,
    mount: &'a MountedBundle,
    tree: Option<&'a UiTree>,
    slots: &'a FxHashMap<ports::ProbeSlot, usize>,
    readers: Readers,
    virtual_rows: BTreeSet<usize>,
}

fn mod_binding_needs_density(key: PropKey) -> bool {
    matches!(
        key,
        PropKey::Builtin(
            BuiltinProp::Outline
                | BuiltinProp::TextOutline
                | BuiltinProp::TextShadow
                | BuiltinProp::TextDecorationThickness
                | BuiltinProp::TextUnderlineOffset
                | BuiltinProp::BoxShadow
                | BuiltinProp::DropShadow
                | BuiltinProp::FilterBlur
                | BuiltinProp::BackdropBlur
                | BuiltinProp::X
                | BuiltinProp::Y
                | BuiltinProp::Transform
        )
    )
}

fn push<T: Copy + Eq + std::hash::Hash>(list: &mut EdgeSet<T>, target: T) {
    if list.last() != Some(&target) {
        list.push(target);
    }
}

impl Link<'_> {
    fn link_nodes(
        &mut self,
        indices: impl Iterator<Item = usize>,
        part_nodes: &mut FxHashMap<(u64, u64), EdgeSet<u32>>,
        mut admission: impl FnMut(usize),
    ) {
        let mount = self.mount;
        for index in indices {
            admission(index);
            let node = &mount.bundle.nodes[index];
            let target = Target::node(index);
            let scope = Some(index);
            let query = Target::query(index);
            // Index lexical descendants, including portal content. Only authored
            // density providers pay for edges, never unrelated sibling trees.
            if let Some(provider) = mount.scale_provider(node.theme_parent) {
                let readers = self.readers.scale.entry(provider).or_default();
                push(readers, target);
                push(readers, query);
            }
            if let Some((tokens, units)) =
                mount
                    .bundle
                    .lifecycle
                    .queries
                    .definition_inputs(mount, index, |frame, dag| {
                        self.dag(dag, Some(frame), scope, query);
                    })
            {
                self.readers.add_units(units, query);
                for address in tokens {
                    if address.0 < 2 {
                        push(
                            self.readers.environment_tokens.entry(address).or_default(),
                            query,
                        );
                    } else {
                        self.token(address, scope, query);
                    }
                }
            }
            for guard in &node.gates {
                self.dag(guard.dag, Some(guard.instance), scope, target);
            }
            let props = node.props();
            let dependencies = node.initial.as_ref().map(|plan| &*plan.dependencies);
            let count = dependencies.map_or(props.len(), <[_]>::len);
            for i in 0..count {
                let prop = match dependencies.map(|ops| ops[i]) {
                    Some(DisplayDependency::Input(op, slot)) => {
                        #[cfg(test)]
                        LINKED_INPUTS.set(LINKED_INPUTS.get() + 1);
                        self.link_input(Some(node.instance), op, slot, target);
                        continue;
                    }
                    Some(DisplayDependency::Units(mask)) => {
                        self.readers.add_units(mask, target);
                        continue;
                    }
                    Some(DisplayDependency::Property(index)) => &props[usize::from(index)],
                    None => &props[i],
                };
                #[cfg(test)]
                LINKED_PROPERTIES.set(LINKED_PROPERTIES.get() + 1);
                let subject = match prop.capture {
                    super::style::Capture::SkinPart { host, .. } => host,
                    _ => index,
                };
                for guard in &prop.guards {
                    self.dag_at(
                        guard.dag,
                        Some(guard.instance),
                        scope,
                        Some(subject),
                        target,
                    );
                }
                self.dag_at(
                    prop.binding.dag,
                    Some(node.prop_instance(prop)),
                    scope,
                    Some(subject),
                    target,
                );
                self.property_effects(&mount.bundle.program, prop.binding, subject, target);
                self.pooled_tokens(prop.binding, Some(node.prop_instance(prop)), scope, target);
                if prop.binding.key == PropKey::Builtin(BuiltinProp::Skin) {
                    self.skin_choices(prop.binding.dag, scope, subject, target, None);
                }
                if let Some(track) = prop.directive.and_then(|record| {
                    mount.bundle.rom.owners[&mount.bundle.instances[node.prop_instance(prop)].owner]
                        .motion
                        .get(&record)
                }) {
                    self.motion_tokens(track, Some(node.prop_instance(prop)), scope, index, target);
                }
                if prop.binding.key == PropKey::Theme {
                    for guard in &prop.guards {
                        self.dag(guard.dag, Some(guard.instance), node.theme_parent, target);
                    }
                    self.dag(
                        prop.binding.dag,
                        Some(node.prop_instance(prop)),
                        node.theme_parent,
                        target,
                    );
                }
            }
            for caller in mount
                .bundle
                .lifecycle
                .structure
                .caller_styles
                .get(&index)
                .into_iter()
                .flatten()
            {
                if let Some(reader) = caller.watch_owner {
                    self.pseudo(reader.node, target, true);
                }
                let owner =
                    &mount.bundle.rom.owners[&mount.bundle.instances[caller.instance].owner];
                for record in &owner.records[caller.record..owner.records[caller.record].end] {
                    for binding in owner.refs(record) {
                        self.property_effects(&mount.bundle.program, binding, index, target);
                        self.pooled_tokens(
                            binding,
                            Some(caller.instance),
                            caller.theme_parent,
                            target,
                        );
                        self.dag_at(
                            binding.dag,
                            Some(caller.instance),
                            caller.theme_parent,
                            scope,
                            target,
                        );
                        if binding.key == PropKey::Builtin(BuiltinProp::Skin) {
                            self.skin_choices(
                                binding.dag,
                                caller.theme_parent,
                                index,
                                target,
                                None,
                            );
                        }
                    }
                    if record.tag == rom::WHEN
                        && let Some(&dag) = owner.payload(record).first()
                    {
                        self.dag_at(
                            dag,
                            Some(caller.instance),
                            caller.theme_parent,
                            scope,
                            target,
                        );
                    }
                    if let (rom::SKIN_SPREAD, [skin]) = (record.tag, owner.payload(record)) {
                        self.skins(
                            SmallVec::from_slice(&[*skin]),
                            caller.theme_parent,
                            index,
                            target,
                            None,
                        );
                    }
                }
                for (_, track) in owner
                    .motion
                    .range(caller.record..owner.records[caller.record].end)
                {
                    self.motion_tokens(
                        track,
                        Some(caller.instance),
                        caller.theme_parent,
                        index,
                        target,
                    );
                }
            }
            if node
                .features
                .has(Features::SKIN | Features::DISABLED | Features::INVALID)
            {
                self.pseudo(index, target, true);
            }
            if node.features.has(Features::SKIN) {
                self.direction(Some(index), target);
            }
            for &part in &node.parts {
                part_nodes.entry(part).or_default().push(index as u32);
            }
        }
    }

    fn value_edges(&mut self, step: ports::ValueStep, target: Target) {
        let mount = self.mount;
        for (frame, node, dag) in step.inputs(mount) {
            // Component arguments can consume density ahead of node projection.
            if self.link_dag(
                &mount.bundle.program,
                None,
                dag,
                frame,
                (node, node),
                target,
            ) && let Some(provider) = mount.scale_provider(node)
            {
                push(self.readers.scale.entry(provider).or_default(), target);
            }
        }
        if let Some(slot) = step.output_slot(mount) {
            self.slot(slot, target);
        }
        for path in step.native_paths(mount) {
            self.path(Some(path), target);
        }
    }
    fn lexical_selectors(&mut self, steps: &super::Slots<ports::ValueStep>, target: Target) {
        let mount = self.mount;
        // A provider may read another provider or a theme selector. Link each
        // once to force a fresh projection before probing structural choices.
        let mut scopes: Vec<_> = self
            .readers
            .theme
            .keys()
            .chain(self.readers.scale.keys())
            .copied()
            .collect();
        let mut linked = FxHashSet::default();
        while let Some(index) = scopes.pop() {
            if !linked.insert(index) {
                continue;
            }
            let node = &mount.bundle.nodes[index];
            // Even a constant multiplier depends on the entire provider chain.
            if node.has_hud_scale()
                && let Some(parent) = mount.scale_provider(node.theme_parent)
            {
                scopes.push(parent);
            }
            let dags = node
                .props()
                .iter()
                .filter(|prop| {
                    matches!(
                        prop.binding.key,
                        PropKey::Theme | PropKey::Builtin(BuiltinProp::HudScale)
                    )
                })
                .flat_map(|prop| {
                    prop.guards
                        .iter()
                        .map(|guard| (Some(guard.instance), Some(index), guard.dag))
                        .chain(std::iter::once((
                            Some(node.prop_instance(prop)),
                            node.theme_parent,
                            prop.binding.dag,
                        )))
                });
            let previous = self.readers.theme.len() + self.readers.scale.len();
            self.structural_dags(steps, dags, target);
            if self.readers.theme.len() + self.readers.scale.len() != previous {
                scopes.extend(
                    self.readers
                        .theme
                        .keys()
                        .chain(self.readers.scale.keys())
                        .filter(|index| !linked.contains(*index)),
                );
            }
        }
    }

    fn structural_dags(
        &mut self,
        steps: &super::Slots<ports::ValueStep>,
        dags: impl IntoIterator<Item = (Option<usize>, Option<usize>, u32)>,
        target: Target,
    ) -> [u64; 4] {
        let mut pending: SmallVec<[_; 8]> = dags.into_iter().collect();
        let origins = self.mount.walk_structural_reads(
            &pending
                .iter()
                .map(|&(frame, _, dag)| (frame, dag))
                .collect(),
        );
        for origin in origins.targets {
            self.path(self.mount.diagnostic_target_path(origin), target);
        }
        self.virtual_rows.extend(origins.virtual_rows);
        let mut visited = FxHashSet::default();
        let mut linked = SmallVec::<[_; 8]>::new();
        while let Some(input @ (frame, node, dag)) = pending.pop() {
            if !visited.insert(input) {
                continue;
            }
            let bundle = &self.mount.bundle.program;
            if self.link_dag(bundle, None, dag, frame, (node, node), target)
                && let Some(provider) = self.mount.scale_provider(node)
            {
                push(self.readers.scale.entry(provider).or_default(), target);
            }
            let chunks = self.mount.bundle.rom.split_lets(bundle, dag);
            for dag in std::iter::once(dag)
                .chain(chunks.iter().map(|c| c.dag))
                .filter_map(|id| bundle.dag(id))
            {
                for source in dag.sources() {
                    if !matches!(
                        source.opcode,
                        OP_LOAD_PARAM | OP_LOAD_STATE | OP_LOAD_CONTEXT
                    ) {
                        continue;
                    }
                    let key = self.mount.value_slot(frame, source.opcode, source.a);
                    let mut next = self.slots.get(&key).copied();
                    while let Some(index) = next {
                        if linked.contains(&index) {
                            break;
                        }
                        linked.push(index);
                        let step = steps[index];
                        pending.extend(step.inputs(self.mount));
                        for path in step.native_paths(self.mount) {
                            self.path(Some(path), target);
                        }
                        next = step
                            .output_slot(self.mount)
                            .and_then(|slot| self.slots.get(&slot).copied());
                    }
                }
            }
        }
        origins.theme_schemas
    }

    fn path(&mut self, path: Option<PathId>, target: Target) {
        if let Some(path) = path {
            push(self.readers.paths.entry(path).or_default(), target);
        }
    }

    fn slot(&mut self, key: ports::ProbeSlot, target: Target) {
        if let Some(&source) = self.slots.get(&key) {
            push(self.readers.outputs.entry(source).or_default(), target);
        }
    }

    fn property_effects(
        &mut self,
        bundle: &FretBundle,
        binding: super::Binding,
        subject: usize,
        target: Target,
    ) {
        use BuiltinProp::*;
        match binding.key {
            PropKey::Builtin(BackdropBlur) | PropKey::ScrimBlur => {
                push(&mut self.readers.transparency_preference, target);
            }
            PropKey::Builtin(Direction) => {
                self.readers.direction_writers.insert(subject);
            }
            PropKey::Builtin(Anchor) => {
                if let Some(parent) = self
                    .tree
                    .and_then(|tree| tree.layout_box_parent(self.mount.bundle.nodes[subject].node))
                {
                    push(self.readers.direction.entry(parent).or_default(), target);
                }
            }
            PropKey::Builtin(
                LabelledBy | AriaLabelledBy | AriaLabelledby | DescribedBy | AriaDescribedBy
                | AriaDescribedby | AriaErrormessage | ForwardFocus | ClearText | DragPreview,
            ) => push(&mut self.readers.handles, target),
            _ => {}
        }
        let mount = self.mount;
        if mount.bundle.bus.material_bindings.is_empty() || binding.key != PropKey::Material {
            return;
        }
        push(&mut self.readers.materials, target);
        if let Some(name) = rom::literal_text(bundle, binding.dag) {
            self.path(
                mount
                    .bundle
                    .bus
                    .material_bindings
                    .get(name)
                    .map(super::BundleMaterialBinding::path),
                target,
            );
        } else {
            for material in mount.bundle.bus.material_bindings.values() {
                self.path(Some(material.path()), target);
            }
        }
    }

    fn theme(&mut self, scope: Option<usize>, target: Target) {
        push(&mut self.readers.tokens, target);
        let mut scope = scope;
        while let Some(index) = scope {
            let node = &self.mount.bundle.nodes[index];
            // Projection selects the local theme before applying this node's
            // properties. Only presence gates can have sampled it earlier.
            if node.theme_scope.is_some()
                && (target != Target::node(index) || !node.gates.is_empty())
            {
                push(self.readers.theme.entry(index).or_default(), target);
            }
            scope = node.theme_parent;
        }
    }

    fn token(&mut self, original: Address, scope: Option<usize>, target: Target) {
        self.theme(scope, target);
        if self
            .mount
            .bundle
            .pools
            .tokens
            .get(&original)
            .is_some_and(|token| matches!(token.tag, 1 | 12))
        {
            let provider = self.mount.nearest_theme_index(scope);
            push(
                self.readers
                    .token_units
                    .entry((original, provider))
                    .or_default(),
                target,
            );
        }
        // Patch references are static, so index the final address once. A named
        // theme may still hide this reader at publication time.
        let mut address = original;
        for i in std::iter::successors(scope, |&i| self.mount.bundle.nodes[i].theme_parent) {
            for id in self
                .mount
                .bundle
                .lifecycle
                .attachments
                .patches(i)
                .iter()
                .rev()
            {
                if let Some(ctx) = id
                    .patch_index()
                    .and_then(|index| self.mount.bundle.program.theme_patches().get(index))
                    && self
                        .mount
                        .bundle
                        .pools
                        .theme_layer(ctx.canonical_hash, &mut address)
                        .is_some()
                {
                    return;
                }
            }
        }
        let readers = self.readers.token_readers.entry(address).or_default();
        let reader = TokenReader {
            original,
            scope,
            target,
        };
        if readers.last() != Some(&reader) {
            readers.push(reader);
        }
    }

    fn layer_token(
        &mut self,
        layer: &ModLayer,
        address: Address,
        scope: Option<usize>,
        target: Target,
    ) {
        if address.0 == 2 {
            if let Some(&host) = layer.imports.get(&address.1) {
                self.token(host, scope, target);
            }
        } else if let Some(&token) = layer.pools.tokens.get(&address) {
            self.readers
                .add_units(layer.pools.token_units(token), target);
        }
    }

    // TextStyle parameters store an address. A unit change can leave that
    // address unchanged, so link its possible tokens in the consumer's scope.
    fn forwarded_styles(&mut self, frame: usize, dag: u32, scope: Option<usize>, target: Target) {
        let image = &self.mount.bundle;
        let mut inputs = SmallVec::<[_; 4]>::from_slice(&[(frame, dag)]);
        let mut cursor = 0;
        while let Some(&(frame, id)) = inputs.get(cursor) {
            cursor += 1;
            let chunks = image.rom.split_lets(&image.program, id);
            for input in std::iter::once(id)
                .chain(chunks.iter().map(|chunk| chunk.dag))
                .filter_map(|id| image.program.dag(id))
            {
                for source in input.sources() {
                    if source.opcode == OP_LOAD_PARAM
                        && let Some(owner) =
                            self.mount
                                .lexical_value_frame(frame, OP_LOAD_PARAM, source.a)
                        && let Some(arg) = image.instances[owner]
                            .actuals
                            .iter()
                            .find(|arg| arg.slot == source.a)
                    {
                        let next = (arg.source, arg.binding.dag);
                        if !inputs.contains(&next) {
                            inputs.push(next);
                        }
                    } else if cursor > 1 && source.opcode == OP_LOAD_TOKEN {
                        let address = (source.a, source.b);
                        if image
                            .pools
                            .tokens
                            .get(&address)
                            .is_some_and(|token| token.tag == 12)
                        {
                            self.token(address, scope, target);
                        }
                    }
                }
            }
        }
    }

    fn pooled_tokens(
        &mut self,
        binding: super::Binding,
        frame: Option<usize>,
        scope: Option<usize>,
        target: Target,
    ) {
        let bundle = &self.mount.bundle.program;
        self.readers
            .add_units(self.mount.bundle.pools.binding_units(binding), target);
        if binding.key.builtin() == Some(fret_loader::schema::BuiltinProp::TextStyle)
            && binding.pool != 5
        {
            self.theme(scope, target);
            if let Some(frame) = frame {
                self.forwarded_styles(frame, binding.dag, scope, target);
            }
        }
        for address in typography::metric_tokens(bundle, binding) {
            self.token(address, scope, target);
        }
        if binding.pool == 4
            && let Some((schema, slot)) = bundle
                .bg_image_template(binding.handle)
                .and_then(|image| image.tint().as_token())
        {
            self.token((u16::from(schema), slot), scope, target);
        }
    }

    fn skin_choices(
        &mut self,
        dag: u32,
        scope: Option<usize>,
        subject: usize,
        target: Target,
        include: Option<&dyn Fn(PropKey) -> bool>,
    ) -> bool {
        let skins = self.mount.skin_ids(dag);
        self.skins(skins, scope, subject, target, include)
    }

    fn skins(
        &mut self,
        skins: SmallVec<[u32; 4]>,
        scope: Option<usize>,
        subject: usize,
        target: Target,
        include: Option<&dyn Fn(PropKey) -> bool>,
    ) -> bool {
        let mut matched = false;
        for (skin, owner) in self.mount.skin_owners(skins) {
            let matches =
                |binding: super::Binding| include.is_none_or(|include| include(binding.key));
            if !owner.bindings.iter().copied().any(matches) {
                continue;
            }
            matched = true;
            if skin.watches_state() {
                self.pseudo(subject, target, true);
            }
            for binding in owner
                .bindings
                .iter()
                .copied()
                .filter(|&binding| matches(binding))
            {
                self.dag_at(binding.dag, None, scope, Some(subject), target);
                self.pooled_tokens(binding, None, scope, target);
                self.property_effects(&self.mount.bundle.program, binding, subject, target);
            }
            for (index, record) in owner.records.iter().enumerate() {
                if let (rom::WHEN, [dag, ..]) = (record.tag, owner.payload(record))
                    && (include.is_none()
                        || owner.records[index + 1..record.end]
                            .iter()
                            .flat_map(|record| owner.refs(record))
                            .any(matches))
                {
                    self.dag_at(*dag, None, scope, Some(subject), target);
                }
            }
            if include
                .is_none_or(|include| include(PropKey::Animation) || include(PropKey::Transition))
            {
                for track in owner.motion.values() {
                    self.motion_tokens(track, None, scope, subject, target);
                }
            }
        }
        matched
    }

    fn mod_parts(&mut self, part_nodes: &FxHashMap<(u64, u64), EdgeSet<u32>>) {
        let mount = self.mount;
        for layer in mount.host.mods.iter().filter(|layer| layer.active) {
            for entry in &layer.overrides {
                for &index in part_nodes.get(&entry.part).into_iter().flatten() {
                    let index = index as usize;
                    let target = Target::node(index);
                    let scope = Some(index);
                    let frame = Some(mount.bundle.nodes[index].instance);
                    let dag = |link: &mut Self, dag| {
                        link.link_dag(
                            &layer.bundle,
                            Some(layer),
                            dag,
                            frame,
                            (scope, scope),
                            target,
                        );
                    };
                    for &binding in &entry.owner.bindings {
                        dag(self, binding.dag);
                        self.property_effects(&layer.bundle, binding, index, target);
                        self.readers
                            .add_units(layer.pools.binding_units(binding), target);
                        for address in typography::metric_tokens(&layer.bundle, binding) {
                            self.layer_token(layer, address, scope, target);
                        }
                        if mod_binding_needs_density(binding.key) {
                            self.readers.add_units(DENSITY, target);
                        }
                    }
                    // Post-cascade protection reads projected state even for constant overrides.
                    self.pseudo(index, target, true);
                    push(&mut self.readers.contrast_preference, target);
                    if !entry.owner.motion.is_empty()
                        || entry
                            .owner
                            .bindings
                            .iter()
                            .any(|b| b.key == PropKey::Builtin(BuiltinProp::TextEffect))
                    {
                        push(&mut self.readers.motion_preference, target);
                    }
                    if entry.guards.values().any(|guard| guard.watches_state()) {
                        self.direction(scope, target);
                    }
                    for &guard in entry.guards.keys() {
                        dag(self, guard);
                    }
                    for track in entry.owner.motion.values() {
                        self.surface_motion(track, target);
                        for input in [
                            track.duration_dag,
                            track.delay_dag,
                            track.iterations_dag,
                            track.curve_dag,
                            track.restart_dag,
                        ] {
                            dag(self, input);
                        }
                        if let Some(frames) = layer.rom.owners.get(&track.frames) {
                            for binding in &frames.bindings {
                                dag(self, binding.dag);
                                if mod_binding_needs_density(binding.key) {
                                    self.readers.add_units(DENSITY, target);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn motion_tokens(
        &mut self,
        track: &rom::MotionTrack,
        frame: Option<usize>,
        scope: Option<usize>,
        subject: usize,
        target: Target,
    ) {
        self.surface_motion(track, target);
        for dag in [
            track.duration_dag,
            track.delay_dag,
            track.iterations_dag,
            track.curve_dag,
            track.restart_dag,
        ] {
            self.dag_at(dag, frame, scope, Some(subject), target);
        }
        if !track.transition()
            && let Some(owner) = self.mount.bundle.rom.owners.get(&track.frames)
        {
            for binding in &owner.bindings {
                self.dag_at(binding.dag, None, scope, Some(subject), target);
            }
        }
    }

    fn surface_motion(&mut self, track: &rom::MotionTrack, target: Target) {
        if track.flags & rom::MOTION_KEEP == 0 {
            push(&mut self.readers.surface_motion, target);
        }
    }

    fn pseudo(&mut self, node: usize, target: Target, projected: bool) {
        for anchor in self.mount.bundle.lifecycle.attachments.watches(node) {
            push(
                self.readers
                    .pseudo
                    .entry(self.mount.bundle.nodes[anchor].node)
                    .or_default(),
                target,
            );
        }
        let node = &self.mount.bundle.nodes[node];
        push(self.readers.pseudo.entry(node.node).or_default(), target);
        if projected {
            for source in &node.visual_sources {
                if let Some(editor) = source.editor {
                    push(self.readers.pseudo.entry(editor).or_default(), target);
                    push(
                        self.readers.editor_readers.entry(editor).or_default(),
                        target,
                    );
                }
                if let Some(id) = self.mount.scoped_handle(source.instance, source.target) {
                    push(self.readers.pseudo.entry(id).or_default(), target);
                }
            }
        }
    }

    fn direction(&mut self, node: Option<usize>, target: Target) {
        let id = node.map_or(self.mount.bundle.root, |index| {
            self.mount.bundle.nodes[index].node
        });
        push(self.readers.direction.entry(id).or_default(), target);
    }

    fn dag(&mut self, dag: u32, frame: Option<usize>, node: Option<usize>, target: Target) {
        self.dag_at(dag, frame, node, node, target);
    }

    fn dag_at(
        &mut self,
        dag: u32,
        frame: Option<usize>,
        scope: Option<usize>,
        subject: Option<usize>,
        target: Target,
    ) {
        self.link_dag(
            &self.mount.bundle.program,
            None,
            dag,
            frame,
            (scope, subject),
            target,
        );
    }

    fn link_input(&mut self, frame: Option<usize>, opcode: u8, slot: u16, target: Target) {
        self.path(
            self.mount
                .diagnostic_input_path(frame, opcode, slot)
                .or_else(|| {
                    matches!(opcode, OP_LOAD_PARAM | OP_LOAD_CONTEXT)
                        .then(|| self.mount.channel_path(frame?, slot))
                        .flatten()
                }),
            target,
        );
        match opcode {
            OP_LOAD_STATE | OP_LOAD_CONTEXT => {
                self.slot(self.mount.value_slot(frame, opcode, slot), target);
            }
            OP_LOAD_PARAM => {
                let key = self.mount.value_slot(frame, opcode, slot);
                self.slot(key, target);
                if let Some(owner) = key.0
                    && self.mount.bundle.instances[owner]
                        .loop_inputs
                        .as_ref()
                        .is_some_and(|inputs| [inputs.item, inputs.index].contains(&Some(slot)))
                {
                    let key = (owner, slot);
                    push(self.readers.parameters.entry(key).or_default(), target);
                }
            }
            _ => {}
        }
    }

    fn link_dag(
        &mut self,
        bundle: &FretBundle,
        layer: Option<&ModLayer>,
        dag: u32,
        frame: Option<usize>,
        (scope, subject): (Option<usize>, Option<usize>),
        target: Target,
    ) -> bool {
        let rom = layer.map_or(self.mount.bundle.rom.as_ref(), |l| &l.rom);
        if bundle.constant_dag(dag) && rom.split_lets(bundle, dag).is_empty() {
            return false;
        }
        let id = dag;
        let Some(root) = bundle.dag(id) else {
            return false;
        };
        if rom.reads_keyed_table(bundle, id) {
            let keyed = &mut self.readers.keyed;
            let watches = keyed.targets.entry(target).or_default();
            if let (Some(tree), Some(store)) = (self.tree, self.store)
                && !frame.is_some_and(|frame| self.mount.bundle.parked_frames.contains(&frame))
            {
                // Skin arguments and caller projection context exist only during
                // real projection. Queue one pass instead of guessing their values.
                if scope != subject
                    || matches!(
                        root.kind,
                        fret_loader::DagOwnerKind::AppSkin | fret_loader::DagOwnerKind::ModSkin
                    )
                {
                    push(&mut keyed.unseeded, target);
                } else {
                    let mut inputs =
                        style::Inputs::app(self.mount, store, frame, scope, Some(tree));
                    inputs.layer = layer;
                    let _capture = KeyedCapture::begin(self.mount, watches, &mut keyed.spare);
                    let mut scratch = fret_core::runtime::FrameScratchBytes::default();
                    let mut detached = vm::Scratch::Detached(tree, &mut scratch);
                    let seeded = if rom.split_lets(bundle, id).is_empty() {
                        vm::evaluate_in_with(bundle, id, &inputs, &mut detached, |_, _| ()).is_ok()
                    } else {
                        style::owned_result(bundle, id, &inputs, &mut detached).is_ok()
                    };
                    if !seeded {
                        push(&mut keyed.unseeded, target);
                    }
                }
            }
        }
        let mut reads_density = false;
        for dag in std::iter::once(root).chain(
            rom.split_lets(bundle, id)
                .iter()
                .filter_map(|chunk| bundle.dag(chunk.dag)),
        ) {
            for (op, &ty) in dag.ops.as_chunks::<8>().0.iter().zip(dag.reg_types) {
                if !matches!(
                    ty & !fret_loader::NULLABLE_TYPE_BIT,
                    TY_LENGTH_ID | TY_SIZE_SPEC_ID
                ) {
                    continue;
                }
                reads_density |= op[0] == OP_LOAD_TOKEN && u16::from_le_bytes([op[2], op[3]]) >= 2;
                let mask = unit_mask(bundle, dag.const_base, op, ty, false);
                reads_density |= mask & (FONT | DENSITY) != 0;
                self.readers.add_units(mask, target);
            }
            for source in dag.sources() {
                reads_density |= source.opcode == OP_LOAD_TOKEN
                    && (source.a, source.b) == crate::runtime::VIEW_HUD_SCALE;
                match source.opcode {
                    OP_LOAD_EXTERN | OP_LOAD_PARAM | OP_LOAD_STATE | OP_LOAD_CONTEXT => {
                        self.link_input(frame, source.opcode, source.a, target);
                    }
                    OP_LOAD_TOKEN if source.a == 0 && matches!(source.b, 4 | 5 | 8) => {
                        self.direction(scope, target);
                        if source.b != 8 {
                            push(
                                self.readers
                                    .environment_tokens
                                    .entry((source.a, source.b))
                                    .or_default(),
                                target,
                            );
                        }
                    }
                    OP_LOAD_TOKEN if (source.a, source.b) == (1, 2) => {
                        push(&mut self.readers.motion_preference, target);
                    }
                    OP_LOAD_TOKEN if (source.a, source.b) == (1, 3) => {
                        push(&mut self.readers.contrast_preference, target);
                    }
                    OP_LOAD_TOKEN if (source.a, source.b) == (1, 6) => {
                        push(&mut self.readers.transparency_preference, target);
                    }
                    OP_LOAD_TOKEN if source.a < 2 => push(
                        self.readers
                            .environment_tokens
                            .entry((source.a, source.b))
                            .or_default(),
                        target,
                    ),
                    OP_LOAD_TOKEN => {
                        if source.a == 2
                            && let Some(&slot) = layer.and_then(|l| l.table_imports.get(&source.b))
                        {
                            self.path(self.mount.extern_path(slot), target);
                            continue;
                        }
                        let address = (source.a, source.b);
                        if let Some(layer) = layer {
                            self.layer_token(layer, address, scope, target);
                        } else {
                            self.token(address, scope, target);
                        }
                    }
                    OP_LOAD_CONTAINER => {
                        if let Some(node) = scope {
                            push(self.readers.layout.entry(node).or_default(), target);
                        }
                    }
                    OP_LOAD_I18N => {
                        push(&mut self.readers.locale, target);
                        if source.a == u16::MAX {
                            push(&mut self.readers.prompts, target);
                        }
                    }
                    _ => {}
                }
            }
            // Pseudo-state operands are intrinsic and have no source tape entry.
            if let Some(node) = subject {
                for &[opcode, _, lo, hi, ..] in dag.ops.as_chunks::<8>().0 {
                    if opcode == OP_LOAD_PSEUDO_STATE {
                        self.pseudo(node, target, true);
                        if u16::from_le_bytes([lo, hi]) & (1 << 6) != 0 {
                            self.direction(Some(node), target);
                            for source in &self.mount.bundle.nodes[node].visual_sources {
                                if source.mask & (1 << 6) != 0
                                    && let Some(id) =
                                        self.mount.scoped_handle(source.instance, source.target)
                                {
                                    push(self.readers.direction.entry(id).or_default(), target);
                                }
                            }
                        }
                    }
                }
            }
        }
        reads_density
    }
}

#[derive(Default)]
struct Work {
    values: OrderedBits,
    nodes: OrderedBits,
    queries: OrderedBits,
}

impl Work {
    fn mark(&mut self, target: Target) {
        let queue = match target.kind() {
            TargetKind::Value => &mut self.values,
            TargetKind::Node => &mut self.nodes,
            TargetKind::Query => &mut self.queries,
            TargetKind::Structure => unreachable!("structural readers have a separate queue"),
        };
        queue.insert(target.index());
    }

    fn extend(&mut self, targets: &[Target]) {
        for &target in targets {
            self.mark(target);
        }
    }
}

struct Removals {
    cursor: RemovalCursor,
    missing: FxHashSet<usize>,
}

#[derive(Default)]
struct SpacerInputs {
    nodes: FxHashMap<NodeId, (u32, Option<NodeId>)>,
    parents: FxHashMap<NodeId, (bool, EdgeSet<u32>)>,
}

impl SpacerInputs {
    fn new(mount: &MountedBundle, tree: &UiTree) -> Self {
        let mut inputs = Self::default();
        for (index, node) in mount
            .bundle
            .nodes
            .indexed()
            .filter(|(_, node)| node.tag == "spacer")
        {
            let parent = tree.layout_box_parent(node.node);
            inputs.nodes.insert(node.node, (index as u32, parent));
            if let Some(parent) = parent {
                inputs.watch(tree, parent, index as u32);
            }
        }
        inputs
    }

    fn watch(&mut self, tree: &UiTree, parent: NodeId, index: u32) {
        let (_, nodes) = self.parents.entry(parent).or_insert_with(|| {
            (
                style::spacer_parent_horizontal(tree, parent),
                EdgeSet::new(),
            )
        });
        push(nodes, index);
    }

    fn unwatch(&mut self, parent: NodeId, index: u32) {
        if let Some((_, nodes)) = self.parents.get_mut(&parent) {
            nodes.remove(index);
            if nodes.is_empty() {
                self.parents.remove(&parent);
            }
        }
    }

    fn update_parent(&mut self, tree: &UiTree, node: NodeId, work: &mut OrderedBits) {
        if let Some((index, old)) = self.nodes.get_mut(&node) {
            let parent = tree.layout_box_parent(node);
            if *old != parent {
                let (index, old) = (*index, std::mem::replace(old, parent));
                if let Some(old) = old {
                    self.unwatch(old, index);
                }
                if let Some(parent) = parent {
                    self.watch(tree, parent, index);
                }
                work.insert(index as usize);
            }
        }
    }

    fn collect(&mut self, tree: &UiTree, work: &mut OrderedBits) {
        if self.nodes.is_empty() {
            return;
        }
        for &node in tree.dirty_nodes() {
            self.update_parent(tree, node, work);
            self.parent_changed(tree, node, work);
        }
    }

    fn parent_changed(&mut self, tree: &UiTree, parent: NodeId, work: &mut OrderedBits) {
        if let Some((old, nodes)) = self.parents.get_mut(&parent) {
            let next = style::spacer_parent_horizontal(tree, parent);
            if *old != next {
                *old = next;
                for &index in nodes.iter() {
                    work.insert(index as usize);
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirectionSource {
    parent: Option<NodeId>,
    authored: Option<LayoutDirection>,
}

impl DirectionSource {
    fn sample(tree: &UiTree, node: NodeId) -> Self {
        Self {
            parent: tree.parent(node),
            authored: tree.authored_layout_direction(node),
        }
    }
}

#[derive(Default)]
struct Directions {
    root: Direction,
    sources: FxHashMap<NodeId, (DirectionSource, EdgeSet<NodeId>)>,
    surfaces: FxHashMap<NodeId, (Direction, EdgeSet<NodeId>)>,
    resolved: FxHashMap<NodeId, Direction>,
}

impl Directions {
    fn new(tree: &UiTree, nodes: impl Iterator<Item = NodeId>) -> Self {
        let mut result = Self {
            root: tree.root_direction(),
            ..Self::default()
        };
        result.add(tree, nodes);
        result
    }
    fn add(&mut self, tree: &UiTree, nodes: impl Iterator<Item = NodeId>) {
        for node in nodes {
            self.resolved
                .insert(node, style::layout_direction(tree, node));
            let surface = tree.interaction_root(node);
            self.surfaces
                .entry(surface)
                .or_insert_with(|| (style::layout_direction(tree, surface), EdgeSet::new()))
                .1
                .push(node);
            for ancestor in std::iter::successors(Some(node), |&node| tree.parent(node)) {
                self.sources
                    .entry(ancestor)
                    .or_insert_with(|| (DirectionSource::sample(tree, ancestor), EdgeSet::new()))
                    .1
                    .push(node);
            }
        }
    }
    fn remove(&mut self, tree: &UiTree, node: NodeId) {
        self.resolved.remove(&node);
        let surface = tree.interaction_root(node);
        if let Some((_, sites)) = self.surfaces.get_mut(&surface) {
            sites.remove(node);
            if sites.is_empty() {
                self.surfaces.remove(&surface);
            }
        }
        for ancestor in std::iter::successors(Some(node), |&id| tree.parent(id)) {
            if let Some((_, sites)) = self.sources.get_mut(&ancestor) {
                sites.remove(node);
                if sites.is_empty() {
                    self.sources.remove(&ancestor);
                }
            }
        }
    }

    fn collect(&mut self, tree: &UiTree, surface_changed: bool, mut changed: impl FnMut(NodeId)) {
        if self.resolved.is_empty() {
            return;
        }
        let mut visit = |node| {
            if let Some(previous) = self.resolved.get_mut(&node) {
                let next = style::layout_direction(tree, node);
                if *previous != next {
                    *previous = next;
                    changed(node);
                }
            }
        };
        let mut reparented = false;
        for &node in tree.dirty_nodes() {
            if let Some((prior, sites)) = self.sources.get_mut(&node) {
                let next = DirectionSource::sample(tree, node);
                if *prior != next {
                    reparented |= prior.parent != next.parent;
                    *prior = next;
                    for &site in sites.iter() {
                        visit(site);
                    }
                }
            }
        }
        let root_changed = self.root != tree.root_direction();
        if root_changed {
            self.root = tree.root_direction();
        }
        if surface_changed || root_changed {
            for (&surface, (prior, sites)) in &mut self.surfaces {
                let next = style::layout_direction(tree, surface);
                if *prior != next {
                    *prior = next;
                    for &site in sites.iter() {
                        visit(site);
                    }
                }
            }
        }
        if reparented {
            *self = Self::new(tree, self.resolved.keys().copied());
        }
    }

    fn note_node_changed(&mut self, tree: &UiTree, node: NodeId, mut changed: impl FnMut(NodeId)) {
        let Some((prior, sites)) = self.sources.get_mut(&node) else {
            return;
        };
        let next = DirectionSource::sample(tree, node);
        if *prior == next {
            return;
        }
        let reparented = prior.parent != next.parent;
        *prior = next;
        for &site in sites.iter() {
            if let Some(previous) = self.resolved.get_mut(&site) {
                let next_dir = style::layout_direction(tree, site);
                if *previous != next_dir {
                    *previous = next_dir;
                    changed(site);
                }
            }
        }
        if reparented {
            *self = Self::new(tree, self.resolved.keys().copied());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct LocaleKey {
    locale: Option<u64>,
    catalog_revision: Option<u64>,
    localizer_generation: u64,
}

impl LocaleKey {
    pub(super) fn sample(store: &DataStore) -> Self {
        Self {
            locale: store
                .catalog_locale()
                .map(|locale| fret_loader::blake3_64(locale.as_bytes())),
            catalog_revision: store.localizer().map(crate::i18n::Localizer::revision),
            localizer_generation: store.localizer_generation(),
        }
    }
}

type View = (Option<SurfaceEnvironment>, Direction, u64, ShortcutPlatform);

struct BranchInputs {
    readers: Readers,
    probes: Option<FxHashMap<usize, BranchSelection>>,
    direction: Directions,
    layout: u64,
    samples: FxHashMap<usize, [Option<f32>; 2]>,
    view: View,
    locale: Option<LocaleKey>,
    prompts: PromptSamples,
    queue: OrderedBits,
}

struct BranchSelection {
    probe: ports::BranchProbe,
    selected: Option<u32>,
}

// The selector sentinel, branch slots and loop slots never share an ordinal,
// including when a different scope adds a branch after loops have been linked.
const SELECTORS: usize = 0;
fn branch_target(i: usize) -> usize {
    2 * i + 1
}
fn loop_target(i: usize) -> usize {
    2 * i + 2
}
fn structure_capacity(mount: &MountedBundle) -> usize {
    1 + 2 * mount
        .bundle
        .branches
        .len()
        .max(mount.bundle.loop_dags.len())
}

impl BranchSelection {
    fn new(mount: &MountedBundle, index: usize) -> Result<Self, BundleError> {
        let branch = mount.bundle.branches[index];
        let dags = branch
            .dags(mount)
            .map(|dag| (branch.instance, dag))
            .collect::<SmallVec<[_; 4]>>();
        Ok(Self {
            probe: ports::BranchProbe::new(mount, &dags)?,
            selected: Some(branch.selected),
        })
    }
}
impl BranchInputs {
    fn new(
        mount: &MountedBundle,
        slots: &FxHashMap<ports::ProbeSlot, usize>,
        steps: &super::Slots<ports::ValueStep>,
        tree: &UiTree,
        store: &DataStore,
        virtual_rows: &mut BTreeSet<usize>,
    ) -> Self {
        let mut link = Link {
            mount,
            store: Some(store),
            tree: Some(tree),
            slots,
            readers: Readers {
                keyed: KeyedReaders {
                    epoch: store.keyed_table_epoch(),
                    ..Default::default()
                },
                ..Readers::default()
            },
            virtual_rows: BTreeSet::new(),
        };
        for (index, &branch) in mount.bundle.branches.indexed() {
            link.structural_dags(
                steps,
                branch
                    .dags(mount)
                    .map(|dag| (Some(branch.instance), branch.theme_parent, dag)),
                Target::structure(branch_target(index)),
            );
        }
        for (index, read) in mount.bundle.loop_dags.indexed() {
            link.structural_dags(
                steps,
                [(Some(read.instance), read.theme_parent, read.dag)],
                Target::structure(loop_target(index)),
            );
        }
        link.lexical_selectors(steps, Target::structure(SELECTORS));
        virtual_rows.append(&mut link.virtual_rows);
        let readers = link.readers;
        let samples = readers
            .layout
            .keys()
            .map(|&node| (node, mount.bundle.lifecycle.queries.extents(node, tree)))
            .collect();
        let direction = Directions::new(tree, readers.direction.keys().copied());
        let locale = (!readers.locale.is_empty()).then(|| LocaleKey::sample(store));
        let probes = mount
            .bundle
            .branches
            .indexed()
            .map(|(i, _)| Ok((i, BranchSelection::new(mount, i)?)))
            .collect::<Result<_, BundleError>>()
            .ok();
        Self {
            direction,
            layout: tree.settled_layout_revision(),
            samples,
            view: Invalidation::view(mount, tree),
            locale,
            prompts: SmallVec::new(),
            probes,
            readers,
            queue: OrderedBits::new(structure_capacity(mount)),
        }
    }

    fn matches(
        &mut self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
        subscription: Option<&Subscription>,
        environment: Option<SurfaceEnvironment>,
    ) -> bool {
        self.readers
            .keyed
            .collect(store, |target| self.queue.insert(target.index()));
        let mut mark = |readers: &[Target]| {
            for &index in readers {
                self.queue.insert(index.index());
            }
        };
        let view = (
            environment,
            tree.root_direction(),
            tree.motion_preference_revision(),
            tree.shortcut_platform(),
        );
        let layout = tree.settled_layout_revision();
        self.direction.collect(
            tree,
            self.layout != layout || self.view.1 != view.1,
            |node| {
                if let Some(readers) = self.readers.direction.get(&node) {
                    mark(readers);
                }
            },
        );
        if self.layout != layout {
            for (node, sample) in &mut self.samples {
                let next = mount.bundle.lifecycle.queries.extents(*node, tree);
                if *sample != next {
                    *sample = next;
                    mark(&self.readers.layout[node]);
                }
            }
        }
        self.layout = layout;
        self.readers
            .surface_changed(mount, self.view.0, view.0, &mut mark);
        if self.view.3 != view.3
            && let Some(edges) = self
                .readers
                .environment_tokens
                .get(&SHORTCUT_PLATFORM_TOKEN)
        {
            mark(edges);
        }
        if high_contrast(self.view.0) != high_contrast(view.0) {
            mark(&self.readers.contrast_preference);
        }
        if self.view.2 != view.2 || reduced_motion(self.view.0) != reduced_motion(view.0) {
            mark(&self.readers.motion_preference);
        }
        self.view = view;
        if let Some(locale) = &mut self.locale {
            let next = LocaleKey::sample(store);
            if *locale != next {
                *locale = next;
                mark(&self.readers.locale);
            }
        }
        if !self.readers.prompts.is_empty() && sample_prompts(mount, tree, &mut self.prompts) {
            mark(&self.readers.prompts);
        }
        if let Some(subscription) = subscription {
            subscription.any_pending(store, |path| {
                if let Some(readers) = self.readers.paths.get(&path) {
                    mark(readers);
                }
                false
            });
        }
        for path in store.staged_paths_since(0) {
            if let Some(readers) = self.readers.paths.get(&path) {
                mark(readers);
            }
        }
        tree.has_pending_selector_changes(|node| {
            if let Some(readers) = self.readers.pseudo.get(node) {
                mark(readers);
            }
            false
        });
        let mut start = 0;
        while let Some(index) = self.queue.first(0, start) {
            start = index + 1;
            if index.is_multiple_of(2) {
                continue;
            }
            self.queue.remove(index);
            let Some(probes) = &mut self.probes else {
                if !mount
                    .scratch
                    .branch_probe
                    .matches(mount, store, tree, environment)
                {
                    self.queue.insert(SELECTORS);
                }
                break;
            };
            let branch = mount.bundle.branches[index / 2];
            let Some(selection) = probes.get_mut(&(index / 2)) else {
                self.queue.insert(SELECTORS);
                break;
            };
            let _capture = self.readers.keyed.capture(mount, Target::structure(index));
            selection.selected = selection.probe.with_values(
                mount,
                store,
                &mut super::vm::Scratch::Live(tree),
                environment,
                |scratch, values| {
                    branch
                        .resolve(mount, store, scratch.live()?, environment, values)
                        .ok()
                },
            );
            if selection.selected != Some(branch.selected) {
                self.queue.insert(index);
            }
        }
        self.queue.first(0, 0).is_none()
    }
}

type PromptSamples = SmallVec<[(SeatId, &'static str, bool); 2]>;

fn sample_prompts(mount: &MountedBundle, tree: &UiTree, samples: &mut PromptSamples) -> bool {
    let seats = std::iter::once(mount.host.inputs.presentation_seat)
        .chain(mount.host.inputs.input_roles.iter().map(|(_, seat)| *seat));
    let locate = |seat| {
        (
            seat,
            tree.controller_glyph_family_for_seat(seat).as_str(),
            tree.focused_for_seat(seat).is_some_and(|id| {
                tree.pseudo_state(id)
                    .contains(fret_core::PseudoState::ENGAGED)
            }),
        )
    };
    if samples.iter().copied().eq(seats.clone().map(locate)) {
        return false;
    }
    samples.clear();
    samples.extend(seats.map(locate));
    true
}

#[derive(Clone, PartialEq, Eq)]
struct Endpoint {
    occupant: Option<OccupantId>,
    parent: Option<NodeId>,
    surface: NodeId,
    available: bool,
    opening: Option<fret_core::behaviors::OpeningId>,
    exiting: bool,
    command: Option<u64>,
}

impl Endpoint {
    fn sample(tree: &UiTree, node: NodeId) -> Self {
        let surface = tree.interaction_root(node);
        Self {
            occupant: tree.occupant_id(node),
            parent: tree.parent(node),
            surface,
            available: tree.is_available(node),
            opening: tree.retained_opening_id(node),
            exiting: tree.is_exiting_snapshot(node),
            command: tree.context_menu_revision(surface, node),
        }
    }
}

#[derive(Default)]
struct Effects {
    portal_inputs: FxHashMap<NodeId, (Endpoint, EdgeSet<u32>)>,
    placement_lengths: EdgeSet<u32>,
    placement_viewport: Option<fret_render::Rect>,
    linked_nodes: FxHashSet<usize>,
    editor_groups: FxHashSet<usize>,
    linked_frames: FxHashSet<usize>,
    attachment_handles: FxHashSet<(usize, u64)>,
    dynamic_attachment: bool,
    seat_inputs: FxHashMap<SeatId, (u64, EdgeSet<u32>, EdgeSet<u32>)>,
    removals: Option<RemovalCursor>,
    command_revision: u64,
    portal_queue: OrderedBits,
    focus_queue: OrderedBits,
    portals: Vec<usize>,
    focus: EdgeSet<u32>,
}

impl Effects {
    fn new(mount: &MountedBundle, tree: &UiTree) -> Self {
        let mut effects = Self::default();
        let sites = &mount.bundle.lifecycle.structure;
        effects.linked_nodes.extend(
            sites
                .portal_sites
                .iter()
                .chain(&sites.decorator_sites)
                .copied(),
        );
        effects
            .linked_nodes
            .extend(sites.focus_policy_sites.iter().map(|&i| i as usize));
        effects.linked_nodes.extend(
            sites
                .decorators
                .iter()
                .flat_map(|link| [link.primary, link.decorator])
                .filter_map(|node| mount.node_index(node)),
        );
        mount
            .bundle
            .port_schedule
            .index_links(&mut effects.linked_nodes, &mut effects.linked_frames);
        if !mount.bundle.lifecycle.structure.portal_sites.is_empty() {
            effects.portal_queue = OrderedBits::new(mount.bundle.nodes.len());
            effects
                .portals
                .reserve(mount.bundle.lifecycle.structure.portal_sites.len());
        }
        if !mount.bundle.lifecycle.structure.focus_sites.is_empty() {
            effects.focus_queue = OrderedBits::new(mount.bundle.nodes.len());
            effects
                .focus
                .values
                .reserve(mount.bundle.lifecycle.structure.focus_sites.len());
        }
        for &index in &mount.bundle.lifecycle.structure.portal_sites {
            let site = &mount.bundle.nodes[index];
            if super::portal_binding::PLACEMENT_LENGTHS
                .iter()
                .any(|name| mount.directive_property(site, name).is_some())
            {
                push(&mut effects.placement_lengths, index as u32);
            }
            let endpoints = effects.track_attachment_handles(
                mount,
                index,
                &["@portal:to", "@anchor_to:", "@anchor_to:target"],
            );
            for node in std::iter::once(site.node).chain(endpoints) {
                for ancestor in std::iter::successors(Some(node), |&node| tree.parent(node)) {
                    let (_, readers) = effects
                        .portal_inputs
                        .entry(ancestor)
                        .or_insert_with(|| (Endpoint::sample(tree, ancestor), EdgeSet::new()));
                    push(readers, index as u32);
                }
            }
            let seat = mount.site_seat(index);
            let (_, readers, _) = effects.seat_inputs.entry(seat).or_insert_with(|| {
                (
                    tree.input_seat_generation(seat),
                    EdgeSet::new(),
                    EdgeSet::new(),
                )
            });
            push(readers, index as u32);
        }
        for &index in &mount.bundle.lifecycle.structure.focus_policy_sites {
            effects.track_attachment_handles(
                mount,
                index as usize,
                &["@focus:up", "@focus:down", "@focus:left", "@focus:right"],
            );
        }
        for &index in &mount.bundle.lifecycle.structure.decorator_sites {
            effects.track_attachment_handles(mount, index, &["@attach_to:", "@attach_to:target"]);
        }
        for &index in &mount.bundle.lifecycle.structure.focus_sites {
            let seat = mount.site_seat(index as usize);
            let (_, _, readers) = effects.seat_inputs.entry(seat).or_insert_with(|| {
                (
                    tree.input_seat_generation(seat),
                    EdgeSet::new(),
                    EdgeSet::new(),
                )
            });
            push(readers, index);
        }
        effects.removals = (!effects.portal_inputs.is_empty()).then(|| tree.removal_cursor());
        effects.command_revision = tree.context_menu_publication_revision();
        effects.placement_viewport =
            effects.placement_viewport(mount, tree, mount.host.environment);
        effects
    }

    fn placement_viewport(
        &self,
        mount: &MountedBundle,
        tree: &UiTree,
        environment: Option<SurfaceEnvironment>,
    ) -> Option<fret_render::Rect> {
        if self.placement_lengths.is_empty() || environment.is_some() {
            return None;
        }
        tree.placement_viewport(mount.sandbox_presentation_surface(tree))
    }

    fn track_attachment_handles(
        &mut self,
        mount: &MountedBundle,
        index: usize,
        properties: &[&str],
    ) -> SmallVec<[NodeId; 3]> {
        use crate::runtime::bundle::ConstantValue;

        properties
            .iter()
            .filter_map(|name| {
                let node = &mount.bundle.nodes[index];
                let prop = mount.directive_property(node, name)?;
                let Some(ConstantValue::Bits(hash)) =
                    rom::literal(&mount.bundle.program, prop.binding.dag)
                        .map(|constant| constant.value)
                else {
                    self.dynamic_attachment = true;
                    return None;
                };
                // Keep the lexical lookup even when there is no live endpoint.
                // An insertion can also shadow a resolved handle in an outer frame.
                for frame in std::iter::successors(Some(node.prop_instance(prop)), |&frame| {
                    mount.bundle.instances[frame].lexical_parent
                }) {
                    self.attachment_handles.insert((frame, hash));
                }
                let id = mount.scoped_handle(node.prop_instance(prop), hash)?;
                if let Some(target) = mount.node_index(id) {
                    self.linked_nodes.insert(target);
                }
                Some(id)
            })
            .collect()
    }

    fn collect(&mut self, mount: &MountedBundle, tree: &UiTree) {
        let viewport = self.placement_viewport(mount, tree, mount.host.environment);
        if self.placement_viewport != viewport {
            self.placement_viewport = viewport;
            for &index in &self.placement_lengths {
                self.portal_queue.insert(index as usize);
            }
        }
        for (&seat, (generation, portals, focus)) in &mut self.seat_inputs {
            let next = tree.input_seat_generation(seat);
            if *generation != next {
                *generation = next;
                for &index in portals.iter() {
                    self.portal_queue.insert(index as usize);
                }
                for &index in focus.iter() {
                    self.focus_queue.insert(index as usize);
                }
            }
        }
        let Some(cursor) = &mut self.removals else {
            return;
        };
        let mut moved = false;
        let mut overflow = false;
        let mut sample_node = |node| {
            if let Some((sample, readers)) = self.portal_inputs.get_mut(&node) {
                let next = Endpoint::sample(tree, node);
                if *sample != next {
                    moved |= sample.parent != next.parent && next.occupant.is_some();
                    *sample = next;
                    for &index in readers.iter() {
                        self.portal_queue.insert(index as usize);
                    }
                }
            }
        };
        match tree.drain_removals(cursor) {
            Ok(nodes) => nodes.for_each(&mut sample_node),
            Err(_) => overflow = true,
        }
        for &node in tree.dirty_nodes() {
            sample_node(node);
        }
        match tree.context_menu_sources_since(self.command_revision) {
            Some(nodes) => nodes.for_each(sample_node),
            None => overflow = true,
        }
        self.command_revision = tree.context_menu_publication_revision();
        if overflow {
            for &index in &mount.bundle.lifecycle.structure.portal_sites {
                self.portal_queue.insert(index);
            }
        }
        if moved || overflow {
            self.portal_inputs = Self::new(mount, tree).portal_inputs;
        }
    }

    fn mark(&mut self, node: &super::Retained, index: usize) {
        if node.features.has(Features::PORTAL) {
            self.portal_queue.insert(index);
        }
        if node.features.has(Features::FOCUS_REQUEST) {
            self.focus_queue.insert(index);
        }
        if let Some((_, readers)) = self.portal_inputs.get(&node.node) {
            for &index in readers {
                self.portal_queue.insert(index as usize);
            }
        }
    }

    fn publish(
        &mut self,
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), super::BundleError> {
        while let Some(index) = self.portal_queue.pop_from(0) {
            self.portals.push(index);
        }
        if !self.portals.is_empty() {
            std::mem::swap(
                &mut mount.bundle.lifecycle.structure.portal_sites,
                &mut self.portals,
            );
            let result = mount.refresh_portals(tree, store);
            std::mem::swap(
                &mut mount.bundle.lifecycle.structure.portal_sites,
                &mut self.portals,
            );
            if result.is_err() {
                for &index in &self.portals {
                    self.portal_queue.insert(index);
                }
            }
            self.portals.clear();
            result?;
        }
        while let Some(index) = self.focus_queue.pop_from(0) {
            self.focus.push(index as u32);
        }
        if !self.focus.is_empty() {
            std::mem::swap(
                &mut mount.bundle.lifecycle.structure.focus_sites,
                &mut self.focus,
            );
            mount.observe_focus_requests(tree, store);
            std::mem::swap(
                &mut mount.bundle.lifecycle.structure.focus_sites,
                &mut self.focus,
            );
            self.focus.clear();
        }
        Ok(())
    }
}

pub(super) struct Invalidation {
    steps: super::Slots<ports::ValueStep>,
    vacant_values: Vec<usize>,
    slots: FxHashMap<ports::ProbeSlot, usize>,
    readers: Readers,
    registrations: Registrations,
    // Only mounts that patch keyed membership need a temporary dependency walk.
    edge_scratch: Option<Box<Readers>>,
    path_readers: Vec<Edges>,
    subscription: Option<Subscription>,
    work: Work,
    view: View,
    layout: u64,
    direction: Directions,
    locale: Option<LocaleKey>,
    prompts: PromptSamples,
    branches: Option<Mutex<BranchInputs>>,
    sandbox_projection: Option<AdmissionInputs>,
    portal_projection: Option<AdmissionInputs>,
    effects: Effects,
    theme_generation: u64,
    material_revision: u64,
    removals: Mutex<Removals>,
    part_nodes: FxHashMap<(u64, u64), EdgeSet<u32>>,
    mods_changed: bool,
    spacers: SpacerInputs,
    control_readers: FxHashMap<PathId, BTreeSet<(NodeId, smol_str::SmolStr)>>,
    control_work: Mutex<SmallVec<[ControlWork; 1]>>,
}

#[derive(Clone, Copy)]
enum AdmissionProjection {
    Sandbox,
    Portals,
}

struct AdmissionInputs {
    keyed: bool,
    paths: FxHashSet<PathId>,
    pseudo: FxHashSet<NodeId>,
    tokens: FxHashSet<Address>,
    environment: bool,
    locale: bool,
    layout: bool,
    contrast_preference: bool,
    motion_preference: bool,
    transparency_preference: bool,
    surface_motion: bool,
}

impl AdmissionInputs {
    fn linker<'a>(
        mount: &'a MountedBundle,
        slots: &'a FxHashMap<ports::ProbeSlot, usize>,
    ) -> Link<'a> {
        Link {
            mount,
            store: None,
            tree: None,
            slots,
            readers: Readers::default(),
            virtual_rows: BTreeSet::new(),
        }
    }

    fn link_node(
        link: &mut Link<'_>,
        index: usize,
        steps: &super::Slots<ports::ValueStep>,
        effects: &Effects,
        projection: AdmissionProjection,
    ) {
        let mount = link.mount;
        let node = &mount.bundle.nodes[index];
        let portal = node.features.has(Features::PORTAL);
        let endpoint = effects.portal_inputs.contains_key(&node.node);
        let include = |key| match projection {
            AdmissionProjection::Sandbox => quota_property(key),
            AdmissionProjection::Portals => portal_property(key, portal, endpoint),
        };
        let mut dags = SmallVec::<[_; 8]>::new();
        for prop in node.props() {
            let key = prop.binding.key;
            if portal
                && key == PropKey::PortalDirective
                && matches!(projection, AdmissionProjection::Portals)
                && mount
                    .bundle
                    .program
                    .string(prop.binding.name)
                    .is_some_and(|name| super::portal_binding::PLACEMENT_LENGTHS.contains(&name))
            {
                continue;
            }
            let scope = if key == PropKey::Theme {
                node.theme_parent
            } else {
                Some(index)
            };
            if !include(key)
                && !(key == PropKey::Builtin(BuiltinProp::Skin)
                    && link.skin_choices(
                        prop.binding.dag,
                        scope,
                        index,
                        Target::structure(0),
                        Some(&include),
                    ))
            {
                continue;
            }
            link.property_effects(
                &mount.bundle.program,
                prop.binding,
                index,
                Target::structure(0),
            );
            dags.push((Some(node.prop_instance(prop)), scope, prop.binding.dag));
            dags.extend(
                prop.guards
                    .iter()
                    .map(|guard| (Some(guard.instance), Some(index), guard.dag)),
            );
            if let Some(track) = prop.directive.and_then(|record| {
                mount.bundle.rom.owners[&mount.bundle.instances[node.prop_instance(prop)].owner]
                    .motion
                    .get(&record)
            }) {
                dags.extend(
                    [
                        track.duration_dag,
                        track.delay_dag,
                        track.iterations_dag,
                        track.curve_dag,
                        track.restart_dag,
                    ]
                    .map(|dag| (Some(node.prop_instance(prop)), scope, dag)),
                );
                link.motion_tokens(
                    track,
                    Some(node.prop_instance(prop)),
                    scope,
                    index,
                    Target::structure(0),
                );
            }
        }
        for caller in mount
            .bundle
            .lifecycle
            .structure
            .caller_styles
            .get(&index)
            .into_iter()
            .flatten()
        {
            let owner = &mount.bundle.rom.owners[&mount.bundle.instances[caller.instance].owner];
            let records = &owner.records[caller.record..owner.records[caller.record].end];
            let mut matched = false;
            for record in records {
                for binding in owner.refs(record) {
                    if include(binding.key)
                        || binding.key == PropKey::Builtin(BuiltinProp::Skin)
                            && link.skin_choices(
                                binding.dag,
                                caller.theme_parent,
                                index,
                                Target::structure(0),
                                Some(&include),
                            )
                    {
                        matched = true;
                        link.property_effects(
                            &mount.bundle.program,
                            binding,
                            index,
                            Target::structure(0),
                        );
                        dags.push((Some(caller.instance), caller.theme_parent, binding.dag));
                    }
                }
                if let (rom::SKIN_SPREAD, [skin]) = (record.tag, owner.payload(record)) {
                    matched |= link.skins(
                        SmallVec::from_slice(&[*skin]),
                        caller.theme_parent,
                        index,
                        Target::structure(0),
                        Some(&include),
                    );
                }
            }
            if !matched {
                continue;
            }
            for record in records {
                if let (rom::WHEN, [dag, ..]) = (record.tag, owner.payload(record)) {
                    dags.push((Some(caller.instance), caller.theme_parent, *dag));
                    link.dag_at(
                        *dag,
                        Some(caller.instance),
                        caller.theme_parent,
                        Some(index),
                        Target::structure(0),
                    );
                }
            }
        }
        if !dags.is_empty() {
            dags.extend(
                node.gates
                    .iter()
                    .map(|guard| (Some(guard.instance), Some(index), guard.dag)),
            );
            link.structural_dags(steps, dags, Target::structure(0));
        }
    }

    fn finish(
        mut link: Link<'_>,
        steps: &super::Slots<ports::ValueStep>,
        virtual_rows: &mut BTreeSet<usize>,
    ) -> Self {
        link.lexical_selectors(steps, Target::structure(0));
        virtual_rows.append(&mut link.virtual_rows);
        Self {
            keyed: !link.readers.keyed.targets.is_empty(),
            environment: link.readers.has_environment() || !link.readers.direction.is_empty(),
            paths: link.readers.paths.into_keys().collect(),
            pseudo: link.readers.pseudo.into_keys().collect(),
            tokens: link.readers.token_readers.into_keys().collect(),
            locale: !link.readers.locale.is_empty(),
            layout: !link.readers.layout.is_empty(),
            contrast_preference: !link.readers.contrast_preference.is_empty(),
            motion_preference: !link.readers.motion_preference.is_empty(),
            transparency_preference: !link.readers.transparency_preference.is_empty(),
            surface_motion: !link.readers.surface_motion.is_empty(),
        }
    }
}

fn quota_property(key: PropKey) -> bool {
    matches!(
        key,
        PropKey::Theme
            | PropKey::Animation
            | PropKey::Transition
            | PropKey::ScrimBlur
            | PropKey::Builtin(
                BuiltinProp::HudScale
                    | BuiltinProp::BackdropBlur
                    | BuiltinProp::FilterBlur
                    | BuiltinProp::DropShadow
                    | BuiltinProp::Mask
                    | BuiltinProp::Isolation
                    | BuiltinProp::BlendMode
                    | BuiltinProp::Opacity
            )
    )
}

fn portal_property(key: PropKey, portal: bool, endpoint: bool) -> bool {
    endpoint
        && matches!(
            key,
            PropKey::Modal
                | PropKey::Builtin(
                    BuiltinProp::Visible
                        | BuiltinProp::Display
                        | BuiltinProp::Disabled
                        | BuiltinProp::A11y
                        | BuiltinProp::AriaHidden
                        | BuiltinProp::Open
                )
        )
        || matches!(
            key,
            PropKey::PortalHost | PropKey::Builtin(BuiltinProp::HudScale)
        )
        || portal
            && matches!(
                key,
                PropKey::Portal
                    | PropKey::PortalDirective
                    | PropKey::PortalOption
                    | PropKey::Builtin(BuiltinProp::Layer | BuiltinProp::Role)
            )
}

#[derive(Default)]
struct ControlWork {
    seen: FxHashSet<NodeId>,
    nodes: Vec<NodeId>,
}

impl super::ScratchBuffer for ControlWork {
    fn clear_on_return(&mut self) {
        self.seen.clear();
        self.nodes.clear();
    }
}

impl Invalidation {
    fn loop_target(mount: &MountedBundle, scope: usize, target: usize) -> bool {
        target != SELECTORS
            && target.is_multiple_of(2)
            && mount
                .bundle
                .loop_dags
                .get(target / 2 - 1)
                .is_some_and(|r| r.scope == Some(scope))
    }

    pub(super) fn has_pending_nested_structure(&self, mount: &MountedBundle, scope: usize) -> bool {
        self.branches.as_ref().is_some_and(|inputs| {
            let inputs = inputs.lock().unwrap_or_else(PoisonError::into_inner);
            let mut start = 0;
            while let Some(target) = inputs.queue.first(0, start) {
                if !Self::loop_target(mount, scope, target) {
                    return true;
                }
                start = target + 1;
            }
            false
        })
    }

    pub(super) fn accept_loop_changes(&self, mount: &MountedBundle, scope: usize) {
        if let Some(inputs) = &self.branches {
            let mut inputs = inputs.lock().unwrap_or_else(PoisonError::into_inner);
            let mut start = 0;
            while let Some(target) = inputs.queue.first(0, start) {
                if Self::loop_target(mount, scope, target) {
                    inputs.queue.remove(target);
                }
                start = target + 1;
            }
        }
    }
}

impl Invalidation {
    #[cfg(all(test, feature = "source"))]
    pub(super) fn value_step_address(&self, frame: usize, slot: u16) -> *const ports::ValueStep {
        let i = self.slots[&(Some(frame), OP_LOAD_PARAM, slot)];
        std::ptr::from_ref(&self.steps[i])
    }
    pub(super) fn unlink_frames(
        &mut self,
        mount: &mut MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
        frames: impl Iterator<Item = usize>,
    ) {
        for frame in frames {
            self.readers.keyed.rows.remove(&frame);
            let mut indices = self.registrations.values.heads.remove(&frame);
            while let Some(index) = self.registrations.values.pop(&mut indices) {
                let step = self.steps[index];
                mount
                    .bundle
                    .port_schedule
                    .patch_steps(std::slice::from_ref(&step), false);
                let target = Target::value(index);
                self.readers.keyed.targets.remove(&target);
                self.readers.keyed.unseeded.remove(target);
                self.unlink_target(mount, tree, store, target);
                self.slots.remove(&step.target);
                self.readers.outputs.remove(&index);
                self.work.values.remove(index);
                self.steps.remove(&mut self.vacant_values, index);
            }
        }
    }

    pub(super) fn link_frames(
        &mut self,
        mount: &mut MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
        frames: impl Iterator<Item = usize>,
    ) {
        let values: SmallVec<[_; 8]> = frames.flat_map(|i| mount.frame_steps(i)).collect();
        if values.is_empty() {
            return;
        }
        mount.bundle.port_schedule.patch_steps(&values, true);
        let first = self.vacant_values.len().saturating_sub(values.len());
        self.vacant_values[first..].sort_unstable_by(|a, b| b.cmp(a));
        for &step in &values {
            let index = self.steps.insert(&mut self.vacant_values, step);
            self.slots.insert(step.target, index);
            self.registrations.value(index, step);
        }
        self.work.values.grow(self.steps.len());
        let mut link = Link {
            mount,
            tree: Some(tree),
            store: None,
            slots: &self.slots,
            readers: Default::default(),
            virtual_rows: Default::default(),
        };
        for &step in &values {
            let i = self.slots[&step.target];
            link.value_edges(step, Target::value(i));
        }
        let delta = link.readers;
        self.link_readers(tree, store, delta);
        for step in values {
            let Some(frame) = step.target.0 else { continue };
            let index = self.slots[&step.target];
            let target = Target::value(index);
            if self.readers.keyed.targets.contains_key(&target) {
                KeyedReaders::index_target(&mut self.readers.keyed.rows, mount, frame, target);
            }
            self.work.values.insert(index);
        }
    }

    pub(super) fn patch_structure(
        &mut self,
        mount: &mut MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
        members: &super::build::Members,
        add: bool,
    ) {
        let mut link = Link {
            mount,
            store: add.then_some(store),
            tree: Some(tree),
            slots: &self.slots,
            readers: Default::default(),
            virtual_rows: Default::default(),
        };
        let mut schemas = [0u64; 4];
        let mut include = |next: [u64; 4]| {
            for (live, mask) in schemas.iter_mut().zip(next) {
                *live |= mask;
            }
        };
        for &i in &members.branches {
            let branch = mount.bundle.branches[i];
            include(
                link.structural_dags(
                    &self.steps,
                    branch
                        .dags(mount)
                        .map(|dag| (Some(branch.instance), branch.theme_parent, dag)),
                    Target::structure(branch_target(i)),
                ),
            );
        }
        for &i in &members.loops {
            let read = mount.bundle.loop_dags[i];
            include(link.structural_dags(
                &self.steps,
                [(Some(read.instance), read.theme_parent, read.dag)],
                Target::structure(loop_target(i)),
            ));
        }
        let mut delta = link.readers;
        if add {
            mount.extend_structural_theme_schemas(schemas);
        }
        // Pooled rows share an input mount whose watches are managed by the
        // pool. Standalone images and source mounts own their subscriptions.
        let owner = mount
            .binding_owner()
            .filter(|_| mount.host.binding_mount.is_none() || mount.registered_source().is_some());
        if add {
            self.ensure_paths(store, &delta);
        }
        let Some(inputs) = &mut self.branches else {
            debug_assert!(members.branches.is_empty() && members.loops.is_empty());
            return;
        };
        let inputs = inputs.get_mut().unwrap_or_else(PoisonError::into_inner);
        inputs.queue.grow(structure_capacity(mount));
        for &i in &members.branches {
            inputs.queue.remove(branch_target(i));
            if let Some(probes) = &mut inputs.probes {
                if add {
                    if let Ok(probe) = BranchSelection::new(mount, i) {
                        probes.insert(i, probe);
                    } else {
                        inputs.probes = None;
                    }
                } else {
                    probes.remove(&i);
                }
            }
        }
        for &i in &members.loops {
            inputs.queue.remove(loop_target(i));
        }
        let mut retired = SmallVec::<[PathId; 4]>::new();
        if add {
            inputs.direction.add(
                tree,
                delta
                    .direction
                    .keys()
                    .copied()
                    .filter(|id| !inputs.readers.direction.contains_key(id)),
            );
            if !delta.locale.is_empty() && inputs.locale.is_none() {
                inputs.locale = Some(LocaleKey::sample(store));
            }
            for &i in delta.layout.keys() {
                inputs
                    .samples
                    .insert(i, mount.bundle.lifecycle.queries.extents(i, tree));
            }
            for &path in delta.paths.keys() {
                if mount.bundle.structural_paths.insert(path)
                    && let Some(owner) = owner
                {
                    store.patch_watch(owner, path, true);
                }
            }
        } else {
            for (&id, removed) in &delta.direction {
                if inputs
                    .readers
                    .direction
                    .get(&id)
                    .is_some_and(|live| live.len() == removed.len())
                {
                    inputs.direction.remove(tree, id);
                }
            }
            for (&i, removed) in &delta.layout {
                if inputs
                    .readers
                    .layout
                    .get(&i)
                    .is_some_and(|live| live.len() == removed.len())
                {
                    inputs.samples.remove(&i);
                }
            }
            for (&path, removed) in &delta.paths {
                if inputs
                    .readers
                    .paths
                    .get(&path)
                    .is_some_and(|live| live.len() == removed.len())
                    && !mount
                        .bundle
                        .port_schedule
                        .structural_native_paths()
                        .any(|p| p == path)
                {
                    mount.bundle.structural_paths.remove(&path);
                    retired.push(path);
                    if let Some(owner) = owner {
                        store.patch_watch(owner, path, false);
                    }
                }
            }
        }
        inputs.readers.patch(&mut delta, add);
        for path in retired {
            self.remove_unused_path(mount, store, path);
        }
    }
    pub(super) fn link_nodes(
        &mut self,
        mount: &MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
        indices: &[usize],
    ) {
        self.work.nodes.grow(mount.bundle.nodes.len());
        // Unlink clears both queues, including after the last query leaves.
        if !self.work.queries.levels.is_empty() || mount.bundle.lifecycle.queries.has_subscribers()
        {
            self.work.queries.grow(mount.bundle.nodes.len());
        }
        let delta = self.node_edges(mount, tree, indices);
        for &node in delta.pseudo.keys() {
            Self::watch_node(tree, node);
        }
        for &target in delta.keyed.targets.keys() {
            if matches!(target.kind(), TargetKind::Node | TargetKind::Query) {
                let frame = mount.bundle.nodes[target.index()].instance;
                KeyedReaders::index_target(&mut self.readers.keyed.rows, mount, frame, target);
            }
        }
        self.link_readers(tree, store, delta);
    }

    pub(super) fn unlink_nodes(
        &mut self,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
        indices: &[usize],
        sites: &mut super::presentation_reload::Sites,
    ) {
        let track_missing = !self
            .removals
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .missing
            .is_empty();
        for &i in indices {
            sites.remove_node(mount, i);
            self.work.nodes.remove(i);
            self.work.queries.remove(i);
            if track_missing {
                self.removals
                    .get_mut()
                    .unwrap_or_else(PoisonError::into_inner)
                    .missing
                    .remove(&i);
            }
            let links = self
                .registrations
                .nodes
                .get_mut(i)
                .map(std::mem::take)
                .unwrap_or_default();
            let node = &mount.bundle.nodes[i];
            if links.0 == 0
                && !self.registrations.unindexed_controls
                && node.parts.is_empty()
                && !node.features.has(Features::FOCUS_REQUEST)
                && node.tag != "spacer"
            {
                continue;
            }
            if links.0 != 0 {
                for target in [Target::node(i), Target::query(i)] {
                    if links.0 & NodeLinks::mask(target, NodeLinks::EDGE) != 0 {
                        self.unlink_target(mount, tree, store, target);
                    }
                    if links.0 & NodeLinks::mask(target, NodeLinks::KEYED) != 0 {
                        let keyed = &mut self.readers.keyed;
                        keyed.targets.remove(&target);
                        keyed.unseeded.remove(target);
                        if let Some(row) = keyed.rows.get_mut(&node.instance) {
                            row.remove(target);
                            if row.is_empty() {
                                keyed.rows.remove(&node.instance);
                            }
                        }
                    }
                }
            }
            if links.0 & NodeLinks::DIRECTION != 0 {
                self.readers.direction_writers.remove(&i);
            }
            for &part in &node.parts {
                remove_edge(&mut self.part_nodes, part, i as u32);
            }
            let controls = &mut self.registrations.controls.heads;
            let mut bindings =
                if links.0 & NodeLinks::CONTROL != 0 || self.registrations.unindexed_controls {
                    controls.remove(&node.node)
                } else {
                    None
                };
            while let Some((path, key)) = self.registrations.controls.pop(&mut bindings) {
                if let Some(readers) = self.control_readers.get_mut(&path) {
                    readers.remove(&(node.node, key));
                    if readers.is_empty() {
                        self.control_readers.remove(&path);
                    }
                }
            }
            if node.features.has(Features::FOCUS_REQUEST) {
                self.effects.focus_queue.remove(i);
                if let Some((_, _, edges)) = self.effects.seat_inputs.get_mut(&mount.site_seat(i)) {
                    edges.remove(i as u32);
                }
            }
            if node.tag == "spacer"
                && !self.spacers.nodes.is_empty()
                && let Some((index, Some(parent))) = self.spacers.nodes.remove(&node.node)
            {
                self.spacers.unwatch(parent, index);
            }
        }
    }

    // Link entering sites only. The live projection seeds new keyed watches.
    fn node_edges(&mut self, mount: &MountedBundle, tree: &UiTree, indices: &[usize]) -> Readers {
        let mut link = Link {
            mount,
            tree: Some(tree),
            store: None,
            slots: &self.slots,
            readers: std::mem::take(self.edge_scratch.get_or_insert_with(Box::default).as_mut()),
            virtual_rows: Default::default(),
        };
        let mut parts = FxHashMap::default();
        let mut control_inputs = !mount.bundle.lifecycle.tables.control_properties.is_empty();
        link.link_nodes(indices.iter().copied(), &mut parts, |i| {
            let node = &mount.bundle.nodes[i];
            if node.features.has(Features::FOCUS_REQUEST) {
                self.effects.focus_queue.grow(mount.bundle.nodes.len());
                self.effects.focus_queue.insert(i);
                let seat = mount.site_seat(i);
                let (_, _, readers) = self.effects.seat_inputs.entry(seat).or_insert_with(|| {
                    (
                        tree.input_seat_generation(seat),
                        EdgeSet::new(),
                        EdgeSet::new(),
                    )
                });
                push(readers, i as u32);
            }
            if node.tag == "spacer" {
                let parent = tree.layout_box_parent(node.node);
                self.spacers.nodes.insert(node.node, (i as u32, parent));
                if let Some(parent) = parent {
                    self.spacers.watch(tree, parent, i as u32);
                }
            }
            control_inputs |= node.needs_control_readers();
            self.work.nodes.insert(i);
        });
        if !parts.is_empty() {
            link.mod_parts(&parts);
            for (key, delta) in parts {
                let sites = self.part_nodes.entry(key).or_default();
                sites.patch(&delta, true);
            }
        }
        if !control_inputs {
            return link.readers;
        }
        let controls =
            mount.control_binding_readers(indices.iter().map(|&i| &mount.bundle.nodes[i]));
        self.registrations.controls(mount, &controls);
        for (path, delta) in controls {
            self.control_readers.entry(path).or_default().extend(delta);
        }
        link.readers
    }

    fn ensure_paths(&mut self, store: &mut DataStore, delta: &Readers) {
        if self.subscription.is_none() && !delta.paths.is_empty() {
            let mut paths: Vec<_> = delta.paths.keys().copied().collect();
            paths.sort_unstable();
            self.path_readers.resize_with(paths.len(), Edges::new);
            self.subscription = store.bundle_changes.subscribe(paths);
        }
        if let Some(subscription) = &mut self.subscription {
            for &path in delta.paths.keys() {
                if subscription.ensure_path(store, path) == Some(self.path_readers.len()) {
                    self.path_readers.push(Edges::new());
                }
            }
        }
    }
    fn remove_unused_path(&mut self, mount: &MountedBundle, store: &mut DataStore, path: PathId) {
        let Some(subscription) = &mut self.subscription else {
            return;
        };
        let Some(index) = subscription.index(path) else {
            return;
        };
        // Structural and admission subscriptions can have no projection edges.
        if !self.path_readers[index].is_empty()
            || mount.bundle.structural_paths.contains(&path)
            || [&self.sandbox_projection, &self.portal_projection]
                .into_iter()
                .flatten()
                .any(|inputs| inputs.paths.contains(&path))
        {
            return;
        }
        if let Some(i) = subscription.remove_path(store, path) {
            self.path_readers.swap_remove(i);
        }
    }

    fn link_readers(&mut self, tree: &UiTree, store: &mut DataStore, mut delta: Readers) {
        self.ensure_paths(store, &delta);
        if !delta.locale.is_empty() && self.locale.is_none() {
            self.locale = Some(LocaleKey::sample(store));
        }
        self.direction.add(
            tree,
            delta
                .direction
                .keys()
                .copied()
                .filter(|id| !self.readers.direction.contains_key(id)),
        );
        self.registrations.index(&delta);
        for (path, edges) in delta.paths.drain() {
            if let Some(i) = self.subscription.as_ref().and_then(|s| s.index(path)) {
                self.path_readers[i].patch(&edges, true);
            }
        }
        self.readers.patch(&mut delta, true);
        if let Some(scratch) = &mut self.edge_scratch {
            **scratch = delta;
        }
    }

    pub(super) fn theme_needs_projection_admission(&self, changed: &[Address]) -> bool {
        [&self.sandbox_projection, &self.portal_projection]
            .into_iter()
            .flatten()
            .any(|inputs| {
                changed
                    .iter()
                    .any(|address| inputs.tokens.contains(address))
            })
    }

    pub(super) fn build(mount: &mut MountedBundle, tree: &UiTree, store: &mut DataStore) -> Self {
        let steps = mount.value_steps();
        let slots = steps
            .indexed()
            .map(|(index, step)| (step.target, index))
            .collect();
        let mut link = Link {
            mount,
            store: Some(store),
            tree: Some(tree),
            slots: &slots,
            readers: Readers {
                keyed: KeyedReaders {
                    epoch: store.keyed_table_epoch(),
                    ..Default::default()
                },
                ..Readers::default()
            },
            virtual_rows: BTreeSet::new(),
        };
        for (index, &step) in steps.indexed() {
            let target = Target::value(index);
            link.value_edges(step, target);
        }
        let mut part_nodes: FxHashMap<_, EdgeSet<u32>> = FxHashMap::default();
        let mut effects = Effects::new(mount, tree);
        let mut sandbox = mount
            .bundle
            .sandbox
            .is_some()
            .then(|| AdmissionInputs::linker(mount, &slots));
        let mut portals = (!mount.bundle.lifecycle.structure.portal_sites.is_empty())
            .then(|| AdmissionInputs::linker(mount, &slots));
        link.link_nodes(
            mount.bundle.nodes.indexed().map(|(i, _)| i),
            &mut part_nodes,
            |index| {
                // Record both ends during the existing dependency walk.
                let node = &mount.bundle.nodes[index];
                if node.wire.is_present() || !node.visual_sources.is_empty() {
                    effects.linked_nodes.insert(index);
                }
                for source in &node.visual_sources {
                    for frame in std::iter::successors(Some(source.instance), |&i| {
                        mount.bundle.instances[i].lexical_parent
                    }) {
                        effects.attachment_handles.insert((frame, source.target));
                    }
                    if let Some(editor) = source.editor.and_then(|id| mount.node_index(id)) {
                        effects.linked_nodes.insert(editor);
                    }
                    if let Some(target) = mount
                        .scoped_handle(source.instance, source.target)
                        .and_then(|id| mount.node_index(id))
                    {
                        effects.linked_nodes.insert(target);
                        if source.borrows_editor() {
                            effects.editor_groups.insert(target);
                        }
                    }
                }
                if let Some(link) = &mut sandbox {
                    AdmissionInputs::link_node(
                        link,
                        index,
                        &steps,
                        &effects,
                        AdmissionProjection::Sandbox,
                    );
                }
                if let Some(link) = &mut portals {
                    AdmissionInputs::link_node(
                        link,
                        index,
                        &steps,
                        &effects,
                        AdmissionProjection::Portals,
                    );
                }
            },
        );
        link.mod_parts(&part_nodes);
        let mut virtual_rows = BTreeSet::new();
        let sandbox_projection =
            sandbox.map(|link| AdmissionInputs::finish(link, &steps, &mut virtual_rows));
        let portal_projection =
            portals.map(|link| AdmissionInputs::finish(link, &steps, &mut virtual_rows));
        let mut readers = link.readers;
        let mut registrations = Registrations::default();
        // Fixed images release the whole graph at once. Only structural scopes
        // can retire an individual node or frame from this graph.
        if !mount.bundle.scopes.is_empty() {
            registrations.index(&readers);
            for (index, &step) in steps.indexed() {
                registrations.value(index, step);
            }
        }
        readers.keyed.index_rows(mount, &steps);
        for admission in [&sandbox_projection, &portal_projection]
            .into_iter()
            .flatten()
        {
            for &path in &admission.paths {
                readers.paths.entry(path).or_default();
            }
        }
        let direction = Directions::new(tree, readers.direction.keys().copied());
        let locale = (!readers.locale.is_empty()
            || [&sandbox_projection, &portal_projection]
                .into_iter()
                .flatten()
                .any(|inputs| inputs.locale))
        .then(|| LocaleKey::sample(store));
        let branches = if mount.bundle.branches.is_empty() && mount.bundle.loop_dags.is_empty() {
            None
        } else {
            let inputs = BranchInputs::new(mount, &slots, &steps, tree, store, &mut virtual_rows);
            for &path in inputs.readers.paths.keys() {
                readers.paths.entry(path).or_default();
            }
            let branches = Mutex::new(inputs);
            drop(branches.lock().unwrap_or_else(PoisonError::into_inner));
            Some(branches)
        };
        for &path in &mount.bundle.structural_paths {
            readers.paths.entry(path).or_default();
        }
        mount
            .bundle
            .structural_virtual_rows
            .append(&mut virtual_rows);
        let mut paths: Vec<_> = std::mem::take(&mut readers.paths).into_iter().collect();
        paths.sort_unstable_by_key(|&(path, _)| path);
        let (paths, path_readers): (_, _) = paths.into_iter().unzip();
        let subscription = store.bundle_changes.subscribe(paths);
        let removals = Mutex::new(Removals {
            cursor: tree.removal_cursor(),
            missing: FxHashSet::default(),
        });
        // Some targets allocate their OS lock on first use.
        drop(removals.lock().unwrap_or_else(PoisonError::into_inner));
        let captured = !mount.bundle.lifecycle.tables.control_properties.is_empty();
        let control_readers = mount.control_binding_readers(
            mount
                .bundle
                .nodes
                .iter()
                .filter(|node| captured || node.needs_control_readers()),
        );
        if !mount.bundle.scopes.is_empty() {
            registrations.controls(mount, &control_readers);
        }
        let control_capacity = control_readers.len();
        let invalidation = Self {
            work: Work {
                values: OrderedBits::new(steps.len()),
                nodes: OrderedBits::new(mount.bundle.nodes.len()),
                queries: if mount.bundle.lifecycle.queries.has_subscribers() {
                    OrderedBits::new(mount.bundle.nodes.len())
                } else {
                    OrderedBits::default()
                },
            },
            steps,
            vacant_values: Vec::new(),
            slots,
            readers,
            registrations,
            edge_scratch: None,
            path_readers,
            subscription,
            view: Self::view(mount, tree),
            layout: tree.settled_layout_revision(),
            direction,
            locale,
            prompts: SmallVec::new(),
            branches,
            sandbox_projection,
            portal_projection,
            effects,
            theme_generation: mount.bundle.motion_generation,
            material_revision: store.material_registry().revision(),
            removals,
            part_nodes,
            mods_changed: false,
            spacers: SpacerInputs::new(mount, tree),
            control_readers,
            control_work: Mutex::new(smallvec::smallvec![ControlWork {
                seen: FxHashSet::with_capacity_and_hasher(control_capacity, Default::default()),
                nodes: Vec::with_capacity(control_capacity),
            }]),
        };
        drop(
            invalidation
                .control_work
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        invalidation
    }

    fn view(mount: &MountedBundle, tree: &UiTree) -> View {
        (
            mount.host.environment,
            tree.root_direction(),
            tree.motion_preference_revision(),
            tree.shortcut_platform(),
        )
    }

    pub(super) fn branches_match(
        &self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
        environment: Option<SurfaceEnvironment>,
    ) -> bool {
        self.branches.as_ref().is_none_or(|branches| {
            branches
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .matches(mount, store, tree, self.subscription.as_ref(), environment)
        })
    }

    pub(super) fn extend_structural_paths(&self, paths: &mut impl Extend<PathId>) {
        if let Some(branches) = &self.branches {
            paths.extend(
                branches
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .readers
                    .paths
                    .keys()
                    .copied(),
            );
        }
    }

    pub(super) fn changed_scopes(&self, mount: &MountedBundle) -> Option<SmallVec<[usize; 4]>> {
        let inputs = self
            .branches
            .as_ref()?
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut scopes = SmallVec::<[usize; 4]>::new();
        let mut start = 0;
        while let Some(target) = inputs.queue.first(0, start) {
            start = target + 1;
            let scope = if target == SELECTORS {
                return None;
            } else if target.is_multiple_of(2) {
                mount.bundle.loop_dags.get(target / 2 - 1)?.scope
            } else {
                inputs.probes.as_ref()?.get(&(target / 2))?.selected?;
                mount.bundle.branches[target / 2].scope
            };
            let index =
                std::iter::successors(scope, |&index| mount.bundle.scopes[index].enclosing())
                    .find(|&index| mount.bundle.scopes[index].local)?;
            if scopes.last() != Some(&index) {
                scopes.push(index);
            }
        }
        scopes.sort_unstable();
        scopes.dedup();
        if scopes.len() > 1 {
            let selected = scopes.clone();
            scopes.retain(|&mut index| {
                !std::iter::successors(mount.bundle.scopes[index].enclosing(), |&i| {
                    mount.bundle.scopes[i].enclosing()
                })
                .any(|i| selected.binary_search(&i).is_ok())
            });
        }
        (!scopes.is_empty()).then_some(scopes)
    }

    pub(super) fn scope_branch_selections(
        &self,
        mount: &MountedBundle,
        scopes: &[usize],
    ) -> BTreeMap<(u64, usize), u32> {
        let Some(inputs) = &self.branches else {
            return BTreeMap::new();
        };
        let inputs = inputs.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(probes) = &inputs.probes else {
            return BTreeMap::new();
        };
        // The live probe uses the anchor's surface direction and lexical inputs.
        // Nested branches evaluate against their newly expanded frames.
        crate::collect_btree_map(scopes.iter().filter_map(|&index| {
            let &ordinal = mount.bundle.scopes[index].members.branches.first()?;
            let branch = mount.bundle.branches[ordinal];
            if branch.scope != Some(index) {
                return None;
            }
            Some((branch.selection_key(mount), probes[&ordinal].selected?))
        }))
    }

    pub(super) fn inherit_scope_work(
        &mut self,
        store: &mut DataStore,
        previous: Self,
        live_index: impl Fn(usize) -> Option<usize>,
        live_frame: impl Fn(usize) -> Option<usize>,
    ) {
        let Self {
            work: mut previous_work,
            steps: prior_steps,
            subscription,
            view,
            locale,
            prompts,
            material_revision,
            effects: mut previous_effects,
            ..
        } = previous;
        self.view = view;
        self.locale = locale.or(self.locale);
        self.prompts = prompts;
        self.material_revision = material_revision;
        if previous_work.values.first(0, 0).is_some() {
            while let Some(index) = previous_work.values.pop_from(0) {
                let (frame, opcode, slot) = prior_steps[index].target;
                let next = match frame {
                    Some(index) => match live_frame(index) {
                        Some(index) => Some(index),
                        None => continue,
                    },
                    None => None,
                };
                if let Some(&index) = self.slots.get(&(next, opcode, slot)) {
                    self.work.values.insert(index);
                }
            }
        }
        while let Some(index) = previous_work.nodes.pop_from(0) {
            if let Some(index) = live_index(index) {
                self.work.nodes.insert(index);
            }
        }
        while let Some(index) = previous_work.queries.pop_from(0) {
            if let Some(index) = live_index(index) {
                self.work.queries.insert(index);
            }
        }
        while let Some(index) = previous_effects.portal_queue.pop_from(0) {
            if let Some(index) = live_index(index) {
                self.effects.portal_queue.insert(index);
            }
        }
        while let Some(index) = previous_effects.focus_queue.pop_from(0) {
            if let Some(index) = live_index(index) {
                self.effects.focus_queue.insert(index);
            }
        }
        if let (Some(next), Some(old)) = (&self.subscription, &subscription) {
            next.inherit_pending(store, old);
        }
    }

    pub(super) fn pending_value_paths(&self, store: &DataStore, paths: &FxHashSet<PathId>) -> bool {
        self.work.values.first(0, 0).is_some()
            || store
                .staged_paths_since(0)
                .any(|path| paths.contains(&path))
            || self
                .subscription
                .as_ref()
                .is_none_or(|sub| sub.any_pending(store, |path| paths.contains(&path)))
    }

    // Changed host samples must participate in controller convergence, even
    // when the structural edit itself is in an unrelated branch.
    pub(super) fn pending_native_outputs(&self, mount: &MountedBundle, store: &DataStore) -> bool {
        let schedule = &mount.bundle.port_schedule;
        let native = |path| schedule.native_paths().any(|p| p == path);
        schedule.has_native_outputs()
            && (store.staged_paths_since(0).any(native)
                || self
                    .subscription
                    .as_ref()
                    .is_some_and(|s| s.any_pending(store, native)))
    }

    pub(super) fn has_external_links(&self) -> bool {
        !self.effects.linked_nodes.is_empty()
            || !self.effects.linked_frames.is_empty()
            || !self.effects.portal_inputs.is_empty()
    }

    pub(super) fn links_touch(
        &self,
        mount: &MountedBundle,
        members: &super::build::Members,
    ) -> bool {
        members
            .frames
            .iter()
            .any(|i| self.effects.linked_frames.contains(i))
            || members.nodes.iter().any(|i| {
                self.effects.linked_nodes.contains(i)
                    || self
                        .effects
                        .portal_inputs
                        .contains_key(&mount.bundle.nodes[*i].node)
            })
    }

    pub(super) fn attachment_reads_handle(&self, frame: usize, hash: u64) -> bool {
        self.effects.attachment_handles.contains(&(frame, hash))
    }

    pub(super) fn has_dynamic_attachment(&self) -> bool {
        self.effects.dynamic_attachment
    }

    // A splice below a visual target can change its unique editor even
    // when neither endpoint of the visual link belongs to the splice.
    pub(super) fn is_editor_group(&self, index: usize) -> bool {
        self.effects.editor_groups.contains(&index)
    }

    pub(super) fn projects_direction(&self, index: usize) -> bool {
        self.readers.direction_writers.contains(&index)
    }

    pub(super) fn collect_effects(&mut self, mount: &MountedBundle, tree: &UiTree) {
        self.effects.collect(mount, tree);
    }

    // Presentation reload can carry pending work only while the current shape is settled.
    pub(super) fn structure_inputs_changed(&self, mount: &MountedBundle, tree: &UiTree) -> bool {
        self.view != Self::view(mount, tree)
            || self.theme_generation != mount.bundle.motion_generation
            || self.branches.as_ref().is_some_and(|branches| {
                let branches = branches.lock().unwrap_or_else(PoisonError::into_inner);
                branches.queue.first(0, 0).is_some()
                    || (!branches.readers.direction.is_empty() || !branches.samples.is_empty())
                        && branches.layout != tree.settled_layout_revision()
            })
    }

    pub(super) fn paths_changed(&self, mount: &MountedBundle, store: &DataStore) -> bool {
        self.binding_paths_changed(store)
            || mount
                .bundle
                .lifecycle
                .resources
                .icon_inputs
                .as_ref()
                .is_some_and(|icons| icons.pending())
            || mount
                .bundle
                .lifecycle
                .resources
                .texture_inputs
                .as_ref()
                .is_some_and(|textures| textures.pending(store))
    }

    fn binding_paths_changed(&self, store: &DataStore) -> bool {
        self.subscription
            .as_ref()
            .is_some_and(|subscription| subscription.any_pending(store, |_| true))
    }

    pub(super) fn environment_changed(
        &self,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
    ) -> bool {
        self.view != Self::view(mount, tree)
            || self.theme_generation != mount.bundle.motion_generation
            || self
                .locale
                .is_some_and(|locale| locale != LocaleKey::sample(store))
    }

    pub(super) fn needs_projection_admission(
        &self,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<SurfaceEnvironment>,
    ) -> bool {
        self.sandbox_projection
            .as_ref()
            .is_some_and(|inputs| self.projection_changed(inputs, mount, tree, store, environment))
    }

    pub(super) fn needs_portal_admission(
        &self,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<SurfaceEnvironment>,
    ) -> bool {
        let Some(inputs) = &self.portal_projection else {
            return false;
        };
        // Effects::collect refreshes placement lengths in place. A change in
        // viewport alone cannot acquire a layer or invalidate a lexical host.
        self.projection_changed(inputs, mount, tree, store, environment)
            || mount.has_resumed_exit_bindings(tree)
            || self.effects.portal_queue.first(0, 0).is_some()
            || self.effects.command_revision != tree.context_menu_publication_revision()
            || tree.dirty_nodes().iter().any(|&node| {
                self.effects
                    .portal_inputs
                    .get(&node)
                    .is_some_and(|(sample, _)| Endpoint::sample(tree, node) != *sample)
            })
            || self
                .effects
                .seat_inputs
                .iter()
                .any(|(&seat, (generation, portals, _))| {
                    !portals.is_empty() && *generation != tree.input_seat_generation(seat)
                })
    }

    fn projection_changed(
        &self,
        inputs: &AdmissionInputs,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<SurfaceEnvironment>,
    ) -> bool {
        let includes = |path| inputs.paths.contains(&path);
        let environment = environment.or(mount.host.host_environment);
        let (before_motion, next_motion) =
            (reduced_motion(self.view.0), reduced_motion(environment));
        (inputs.keyed && self.readers.keyed.epoch != store.keyed_table_epoch())
            || (!inputs.paths.is_empty()
                && (store.staged_paths_since(0).any(includes)
                    || self
                        .subscription
                        .as_ref()
                        .is_some_and(|sub| sub.any_pending(store, includes))))
            || inputs.environment
                && (environment_without_preferences(environment)
                    != environment_without_preferences(self.view.0)
                    || self.view.1 != tree.root_direction()
                    || self.view.3 != tree.shortcut_platform()
                        && self
                            .readers
                            .environment_tokens
                            .contains_key(&SHORTCUT_PLATFORM_TOKEN))
            || inputs.contrast_preference
                && high_contrast(environment) != high_contrast(self.view.0)
            || inputs.transparency_preference
                && reduced_transparency(environment) != reduced_transparency(self.view.0)
            || inputs.motion_preference
                && (self.view.2 != tree.motion_preference_revision()
                    || before_motion != next_motion)
            || inputs.surface_motion && (before_motion == Some(true)) != (next_motion == Some(true))
            || inputs.locale
                && self
                    .locale
                    .is_some_and(|locale| locale != LocaleKey::sample(store))
            || !inputs.pseudo.is_empty()
                && tree.has_pending_selector_changes(|node| inputs.pseudo.contains(node))
            || inputs.layout
                && mount.has_pending_container_query_feedback(
                    tree,
                    tree.interaction_root(mount.bundle.root),
                )
    }

    pub(super) fn pending_controls(
        &self,
        store: &DataStore,
        mut include: impl FnMut(NodeId, &str) -> bool,
        visit: impl FnMut(NodeId),
    ) {
        let mut work = super::LocalScratch::checkout(&self.control_work);
        let ControlWork { seen, nodes } = &mut work.value;
        let mut collect = |path| {
            for (node, property) in self.control_readers.get(&path).into_iter().flatten() {
                if !seen.contains(node) && include(*node, property) {
                    seen.insert(*node);
                    nodes.push(*node);
                }
            }
        };
        for path in store.staged_paths_since(0) {
            collect(path);
        }
        if let Some(subscription) = &self.subscription {
            subscription.any_pending(store, |path| {
                collect(path);
                false
            });
        }
        nodes.drain(..).for_each(visit);
    }

    pub(super) fn reads_path(&self, path: PathId) -> bool {
        self.subscription
            .as_ref()
            .is_some_and(|subscription| subscription.reads(path))
    }

    pub(super) fn keyed_pending(&self, store: &DataStore) -> bool {
        let pending =
            |k: &KeyedReaders| !k.unseeded.is_empty() || k.epoch != store.keyed_table_epoch();
        pending(&self.readers.keyed)
            || self.branches.as_ref().is_some_and(|b| {
                pending(
                    &b.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .readers
                        .keyed,
                )
            })
    }

    pub(super) fn has_pending_values(&self, mount: &MountedBundle, store: &DataStore) -> bool {
        self.keyed_pending(store)
            || self.paths_changed(mount, store)
            || self
                .locale
                .is_some_and(|locale| locale != LocaleKey::sample(store))
            || store
                .staged_paths_since(0)
                .any(|path| mount.reads_path(path))
    }

    pub(super) fn inherit_pending(&mut self, store: &mut DataStore, previous: Self) {
        // A freshly linked graph compacts vacant row arguments and can
        // assign different value ordinals after a refill.
        if self.steps.len() != previous.steps.len() || self.slots != previous.slots {
            self.inherit_scope_work(store, previous, Some, Some);
            return;
        }
        self.effects.portal_queue = previous.effects.portal_queue;
        self.effects.focus_queue = previous.effects.focus_queue;
        self.effects.placement_viewport = previous.effects.placement_viewport;
        self.work = previous.work;
        self.view = previous.view;
        self.layout = previous.layout;
        self.locale = previous.locale;
        self.prompts = previous.prompts;
        self.theme_generation = previous.theme_generation;
        self.material_revision = previous.material_revision;
        self.removals = previous.removals;
        if let (Some(next), Some(old)) = (&self.subscription, &previous.subscription) {
            next.inherit_pending(store, old);
        }
    }

    pub(super) fn clear_consumed_bundle_changes(&self, store: &DataStore) {
        if let Some(subscription) = &self.subscription {
            subscription.clear(store);
        }
    }

    pub(super) fn collect(
        &mut self,
        mount: &mut MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
    ) {
        self.readers.keyed.collect(store, |target| {
            self.work.mark(target);
            // A virtual slot's bucket subscription is an independent invalidation
            // source. Republish its direct readers on bucket collisions and full
            // journal invalidation, even if the sampled fallback remains equal.
            if !mount.bundle.virtual_windows.is_empty()
                && target.kind() == TargetKind::Value
                && let Some(step) = self.steps.get(target.index())
                && step.target.0.is_some_and(|frame| {
                    mount.bundle.instances[frame]
                        .loop_inputs
                        .as_ref()
                        .is_some_and(|inputs| inputs.source.is_none())
                })
                && let Some(readers) = self.readers.outputs.get(&target.index())
            {
                self.work.extend(readers);
            }
        });
        // Structural admission samples the context before binding publication.
        // A scope switched during this flush must be probed on the next one.
        self.theme_generation = mount.bundle.motion_generation;
        if let Some(subscription) = &self.subscription {
            subscription.drain(store, |index| self.work.extend(&self.path_readers[index]));
            // Phase B reads staged inputs directly. The subscription inbox is
            // shared with live mounts and only receives committed changes.
            if store.defers_publication_notifications() {
                for index in store
                    .staged_paths_since(0)
                    .filter_map(|path| subscription.index(path))
                {
                    self.work.extend(&self.path_readers[index]);
                }
            }
        }
        if let Some(textures) = &mount.bundle.lifecycle.resources.texture_inputs {
            textures.collect(store, tree, |index| self.work.nodes.insert(index));
        }
        if let Some(icons) = &mount.bundle.lifecycle.resources.icon_inputs {
            icons.collect(tree, |index| self.work.nodes.insert(index));
        }
        let view = Self::view(mount, tree);
        let layout = tree.settled_layout_revision();
        let layout_changed = self.layout != layout;
        self.layout = layout;
        self.direction
            .collect(tree, layout_changed || self.view.1 != view.1, |node| {
                if let Some(readers) = self.readers.direction.get(&node) {
                    self.work.extend(readers);
                }
            });
        // Scoped reconciliation may collect twice before publishing the work.
        mount.scratch.updating_environment |= self.view.0 != view.0;
        self.readers
            .surface_changed(mount, self.view.0, view.0, |edges| self.work.extend(edges));
        if self.view.3 != view.3
            && let Some(edges) = self
                .readers
                .environment_tokens
                .get(&SHORTCUT_PLATFORM_TOKEN)
        {
            self.work.extend(edges);
        }
        if high_contrast(self.view.0) != high_contrast(view.0) {
            self.work.extend(&self.readers.contrast_preference);
        }
        let (before_motion, next_motion) = (reduced_motion(self.view.0), reduced_motion(view.0));
        if self.view.2 != view.2 || before_motion != next_motion {
            self.work.extend(&self.readers.motion_preference);
        }
        // Core already settles live playheads for its own preference revision.
        if (before_motion == Some(true)) != (next_motion == Some(true)) {
            self.work.extend(&self.readers.surface_motion);
        }
        self.view = view;
        if let Some(current) = &mut self.locale {
            let next = LocaleKey::sample(store);
            if *current != next {
                *current = next;
                self.work.extend(&self.readers.locale);
            }
        }
        if !self.readers.prompts.is_empty() && sample_prompts(mount, tree, &mut self.prompts) {
            self.work.extend(&self.readers.prompts);
        }
        let material_revision = store.material_registry().revision();
        if self.material_revision != material_revision {
            self.material_revision = material_revision;
            self.work.extend(&self.readers.materials);
        }
        self.spacers.collect(tree, &mut self.work.nodes);
        self.collect_pseudo(mount, tree);
        for node in tree.drain_finished_text_edits(|node| {
            mount
                .node_index(*node)
                .is_some_and(|index| mount.bundle.nodes[index].defaults.editor.is_some())
        }) {
            if let Some(index) = mount.node_index(node) {
                self.work.nodes.insert(index);
            }
        }
        let removed = self
            .removals
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for &index in &removed.missing {
            if mount.is_live_node(mount.bundle.nodes[index].node) {
                self.work.nodes.insert(index);
            }
        }
    }

    pub(super) fn collect_pseudo(&mut self, mount: &MountedBundle, tree: &mut UiTree) {
        if !tree.has_pending_selector_changes(|_| true) {
            return;
        }
        let exits = tree.has_pending_selector_changes(|node| {
            mount.node_index(*node).is_some() && tree.is_exiting_snapshot(*node)
        });
        let matches = |node: &NodeId| {
            self.readers.pseudo.contains_key(node) || mount.node_index(*node).is_some()
        };
        let mut mark = |node: NodeId| {
            if let Some(targets) = self.readers.pseudo.get(&node) {
                self.work.extend(targets);
            }
            if exits && let Some(index) = mount.node_index(node) {
                self.work.nodes.insert(index);
            }
        };
        for node in tree.drain_pseudo_dirty(matches) {
            mark(node);
        }
        for node in tree.drain_state_attr_changes(matches) {
            mark(node);
        }
    }

    pub(super) fn watch_state_attrs(&self, tree: &mut UiTree) {
        for &node in self.readers.pseudo.keys() {
            Self::watch_node(tree, node);
        }
    }
    fn watch_node(tree: &mut UiTree, node: NodeId) {
        const ATTRS: [&str; 10] = [
            "data-active",
            "data-dragging",
            "data-scrubbing",
            "data-swiping",
            "data-drop-target",
            "data-invalid",
            "data-disabled",
            "data-state",
            "data-autoplay",
            "data-tree-focused",
        ];
        tree.watch_state_attrs(node, ATTRS);
    }

    pub(super) fn update_values(
        &mut self,
        mount: &mut MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
    ) {
        let mut next = 0;
        while let Some(index) = self.work.values.pop_from(next) {
            let step = self.steps[index];
            if step
                .target
                .0
                .is_some_and(|frame| mount.bundle.parked_frames.contains(&frame))
            {
                next = index + 1;
                continue;
            }
            let _capture = self.readers.keyed.capture(mount, Target::value(index));
            if step.refresh(mount, store, tree) {
                mount.queue_event_value(step.target);
                if let Some(targets) = self.readers.outputs.get(&index) {
                    self.work.extend(targets);
                    // A newly linked consumer may occupy an earlier vacancy.
                    if targets
                        .iter()
                        .any(|t| t.kind() == TargetKind::Value && t.index() < index)
                    {
                        next = 0;
                        continue;
                    }
                }
            }
            next = index + 1;
        }
        mount.publish_event_values();
    }

    // A group or prefix can precede its editor in document order. Consume only
    // earlier readers invalidated by this editor, without restarting the cascade.
    pub(super) fn take_editor_readers(
        &mut self,
        editor: NodeId,
        before: usize,
    ) -> SmallVec<[usize; 2]> {
        let mut readers = SmallVec::new();
        if let Some(targets) = self.readers.editor_readers.get(&editor) {
            for &target in targets {
                let index = target.index();
                if target.kind() == TargetKind::Node
                    && index < before
                    && self.work.nodes.first(0, index) == Some(index)
                {
                    self.work.nodes.pop_from(index);
                    readers.push(index);
                }
            }
        }
        readers
    }

    pub(super) fn next_node(&mut self, start: usize) -> Option<usize> {
        self.work.nodes.pop_from(start)
    }

    pub(super) fn project_effects(
        &mut self,
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), super::BundleError> {
        self.effects.collect(mount, tree);
        self.effects.publish(mount, tree, store)
    }

    pub(super) fn mark_effects(&mut self, node: &super::Retained, index: usize) {
        self.effects.mark(node, index);
    }

    pub(super) fn input_seats_changed(&mut self, mount: &MountedBundle, tree: &UiTree) {
        self.effects = Effects::new(mount, tree);
        for &index in &mount.bundle.lifecycle.structure.portal_sites {
            self.effects.portal_queue.insert(index);
        }
        for &index in &mount.bundle.lifecycle.structure.focus_sites {
            self.effects.focus_queue.insert(index as usize);
        }
    }

    pub(super) fn query_capture(
        &mut self,
        mount: &MountedBundle,
        index: usize,
    ) -> Option<KeyedCapture<'_>> {
        let target = Target::query(index);
        self.readers.keyed.capture(mount, target)
    }

    pub(super) fn node_capture(
        &mut self,
        mount: &MountedBundle,
        index: usize,
    ) -> Option<KeyedCapture<'_>> {
        self.readers.keyed.capture(mount, Target::node(index))
    }
    pub(super) fn recycle_keyed_row(&mut self, frame: usize, active: bool) -> bool {
        let keyed = &mut self.readers.keyed;
        if let Some(targets) = keyed.rows.get(&frame) {
            for &target in targets {
                if let Some(keyed_watches) = keyed.targets.get_mut(&target) {
                    keyed_watches.clear();
                }
                if active {
                    self.work.mark(target);
                }
            }
            return !targets.is_empty();
        }
        false
    }

    pub(super) fn mark_node(&mut self, index: usize) {
        self.work.nodes.insert(index);
    }

    pub(super) fn scoped_handles_changed(&mut self) {
        self.work.extend(&self.readers.handles);
    }

    pub(super) fn collect_query_definitions(&mut self, queries: &mut super::queries::Queries) {
        let mut next = 0;
        while let Some(index) = self.work.queries.pop_from(next) {
            queries.invalidate_definitions(index);
            next = index + 1;
        }
    }

    pub(super) fn parameter_changed(&mut self, frame: usize, slot: u16) {
        if let Some(readers) = self.readers.parameters.get(&(frame, slot)) {
            self.work.extend(readers);
        }
    }

    pub(super) fn direction_changed(&mut self, tree: &UiTree, node: NodeId) {
        let work = &mut self.work;
        let readers = &self.readers.direction;
        self.direction.note_node_changed(tree, node, |site| {
            if let Some(targets) = readers.get(&site) {
                work.extend(targets);
            }
        });
    }

    pub(super) fn scale_changed(&mut self, index: usize) {
        if let Some(targets) = self.readers.scale.get(&index) {
            self.work.extend(targets);
        }
        if let Some(branches) = &mut self.branches {
            let branches = branches.get_mut().unwrap_or_else(PoisonError::into_inner);
            for &branch in branches.readers.scale.get(&index).into_iter().flatten() {
                branches.queue.insert(branch.index());
            }
        }
    }

    pub(super) fn theme_changed(&mut self, index: usize) {
        if let Some(targets) = self.readers.theme.get(&index) {
            self.work.extend(targets);
        }
        if let Some(branches) = &mut self.branches {
            let branches = branches.get_mut().unwrap_or_else(PoisonError::into_inner);
            for &branch in branches.readers.theme.get(&index).into_iter().flatten() {
                branches.queue.insert(branch.index());
            }
        }
    }

    pub(super) fn inherited_theme_changed(&mut self, mount: &MountedBundle, changed: &[Address]) {
        for &address in changed {
            for &TokenReader {
                original,
                scope,
                target,
            } in self
                .readers
                .token_readers
                .get(&address)
                .into_iter()
                .flatten()
            {
                let mut resolved = original;
                let masked =
                    std::iter::successors(scope, |&index| mount.bundle.nodes[index].theme_parent)
                        .any(|index| {
                            mount
                                .bundle
                                .pools
                                .theme_override(&mount.bundle.nodes[index].themes, &mut resolved)
                                .is_some()
                        });
                if !masked && resolved == address {
                    self.work.extend(std::slice::from_ref(&target));
                }
            }
        }
    }

    pub(super) fn mods_changed(&mut self, mods: &[ModLayer]) {
        self.work.extend(&self.readers.tokens);
        for &index in mods
            .iter()
            .flat_map(|layer| &layer.overrides)
            .filter_map(|entry| self.part_nodes.get(&entry.part))
            .flatten()
        {
            self.work.nodes.insert(index as usize);
        }
        self.mods_changed = true;
    }

    pub(super) fn relink_mods(
        &mut self,
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        if self.mods_changed {
            self.collect(mount, store, tree);
            let next = Self::build(mount, tree, store);
            let previous = std::mem::replace(self, next);
            self.inherit_pending(store, previous);
            self.watch_state_attrs(tree);
        }
    }

    pub(super) fn spacer_parent_changed(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        contents_changed: bool,
    ) {
        if contents_changed && !self.spacers.nodes.is_empty() {
            // A contents transition changes box ancestry after dirty collection.
            // Stop at the next box, whose children still have the same parent.
            let mut pending = SmallVec::<[NodeId; 8]>::from_slice(tree.children(node));
            while let Some(child) = pending.pop() {
                self.spacers
                    .update_parent(tree, child, &mut self.work.nodes);
                if tree
                    .style(child)
                    .is_some_and(|s| s.display_mode == fret_core::layout::DisplayMode::Contents)
                {
                    pending.extend_from_slice(tree.children(child));
                }
            }
        }
        self.spacers
            .parent_changed(tree, node, &mut self.work.nodes);
    }

    pub(super) fn has_missing_visible(
        &self,
        mount: &MountedBundle,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> bool {
        self.sync_removals(mount, tree)
            .missing
            .iter()
            .any(|&index| {
                std::iter::successors(Some(index), |&index| mount.bundle.nodes[index].parent).all(
                    |index| {
                        style::gates_pass(
                            mount,
                            &mount.bundle.nodes[index].gates,
                            store,
                            tree,
                            index,
                        )
                    },
                )
            })
    }

    pub(super) fn has_missing_nodes(&self, mount: &MountedBundle, tree: &UiTree) -> bool {
        !self.sync_removals(mount, tree).missing.is_empty()
    }

    fn sync_removals(&self, mount: &MountedBundle, tree: &UiTree) -> MutexGuard<'_, Removals> {
        let mut removed = self.removals.lock().unwrap_or_else(PoisonError::into_inner);
        let Removals { cursor, missing } = &mut *removed;
        match tree.drain_removals(cursor) {
            Ok(nodes) => missing.extend(nodes.filter_map(|node| mount.node_index(node))),
            Err(_) => {
                missing.extend(
                    mount.bundle.nodes.indexed().filter_map(|(index, node)| {
                        tree.kind(node.node).is_none().then_some(index)
                    }),
                )
            }
        }
        removed
    }
}

#[cfg(test)]
#[test]
fn environment_partitions_units_and_tokens() {
    use fret_core::layout::ViewportMetrics;

    let mut readers = Readers::default();
    for target in 0..512 {
        readers.add_units(
            length_units(u64::from(fret_loader::LEN_TAG_PX) << 32),
            Target::node(target),
        );
    }
    readers.add_units(WIDTH, Target::node(512));
    readers.add_units(HEIGHT, Target::node(513));
    readers.add_units(FONT, Target::node(514));
    readers.add_units(DENSITY, Target::node(515));
    readers
        .environment_tokens
        .entry((0, 0))
        .or_default()
        .push(Target::node(516));
    readers
        .environment_tokens
        .entry((0, 1))
        .or_default()
        .push(Target::node(517));
    readers
        .environment_tokens
        .entry((0, 6))
        .or_default()
        .push(Target::node(518));
    let before = SurfaceEnvironment::new(ViewportMetrics::new([200.0, 100.0]), 1.0, 1.0);
    let mut after = before;
    after.viewport = after.viewport.with_size([300.0, after.viewport.size()[1]]);
    let mut work = Vec::new();
    readers.environment_changed(Some(before), Some(after), |targets| {
        work.extend(targets.iter().map(|t| t.index()))
    });
    assert_eq!(work, [512, 516]);
    work.clear();
    after = before;
    after.font_scale = 1.5;
    readers.environment_changed(Some(before), Some(after), |targets| {
        work.extend(targets.iter().map(|t| t.index()))
    });
    assert_eq!(work, [514]);
    work.clear();
    let mapped = SurfaceEnvironment::new(before.viewport, 1.5, 1.5);
    readers.environment_changed(Some(before), Some(mapped), |targets| {
        work.extend(targets.iter().map(|t| t.index()))
    });
    assert!(work.is_empty());
    readers.environment_changed(Some(mapped), Some(mapped.with_hud_scale(1.5)), |targets| {
        work.extend(targets.iter().map(|t| t.index()))
    });
    assert_eq!(work, [515, 518]);
    let zero = Some(SurfaceEnvironment::new(
        ViewportMetrics::new([0.0; 2]),
        1.0,
        1.0,
    ));
    for (before, after) in [(None, zero), (zero, None)] {
        work.clear();
        readers.environment_changed(before, after, |targets| {
            work.extend(targets.iter().map(|t| t.index()))
        });
        assert_eq!(work, [512, 513, 514]);
    }
}

#[cfg(test)]
#[test]
fn growing_a_smaller_range_preserves_pending_high_ordinals() {
    let mut work = OrderedBits::new(8193);
    work.insert(8192);
    work.grow(1);
    work.insert(2);
    assert_eq!(work.pop_from(0), Some(2));
    assert_eq!(work.pop_from(0), Some(8192));
    assert_eq!(work.pop_from(0), None);
}

#[test]
#[cfg(feature = "source")]
fn parked_component_watches_and_forwarded_inputs_survive_relink() {
    use super::{BundleMountOptions, PreparedBundleUpdate, UiValue};
    use crate::patch::{VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize};
    let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly levels: KeyedTable<Int, Number>
component Child(level: Number, id: Int) { text(f"{id}", opacity: level) }
component Item(value: Int) {
    row(h: 20px, opacity: lookup(levels, value) ?? 1.0) {
        Child(level: lookup(levels, value) ?? 1.0, id: value)
    }
}
skin Badge { opacity: 0.25
    when .hover { opacity: 0.75 }
}
export component Main() {
    col {
        frame(skin: Badge)
        scroll_view &list(w: 100px, h: 40px) {
            for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) { Item(value: item) }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let next = FretBundle::compile_single_module(&source.replace(".hover", ".checked")).unwrap();
    let snapshot = |revision, range| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            (0..4)
                .map(|id| (crate::ValueKey::U64(id), UiValue::I64(id as i64)))
                .collect(),
            range,
            VirtualRowSize::Fixed(20.),
        )
        .unwrap()
        .with_order_revision(1)
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 0..2)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("levels")];
    let table = store.create_keyed_table();
    store.set_keyed_table(paths[0], table).unwrap();
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            options.with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let spare = tree.children(list)[1];
    let child = tree.children(spare)[0];
    let watch_count = |mount: &MountedBundle| {
        mount
            .bundle
            .lifecycle
            .invalidation
            .as_ref()
            .unwrap()
            .readers
            .keyed
            .targets
            .values()
            .filter(|w| !w.is_empty())
            .count()
    };
    assert_eq!(watch_count(&mount), 4);
    for (revision, range) in [(2, 0..1), (3, 0..2), (4, 2..4)] {
        mount
            .stage_virtual_adapter("rows", snapshot(revision, range))
            .unwrap();
        let plan = mount
            .prepare_bundle_structure(
                &mut tree,
                &mut store,
                Some(mount.requested_adapters()),
                None,
                Default::default(),
            )
            .unwrap();
        assert!(
            matches!(plan, Some(PreparedBundleUpdate::Window(_))),
            "revision {revision}"
        );
        mount.publish_update(&mut tree, &mut store, plan).unwrap();
        if revision == 2 {
            assert_eq!(watch_count(&mount), 2);
            store
                .upsert_keyed_entry(table, 1i64.into(), UiValue::F64(0.5))
                .unwrap();
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(mount.last_flush_node_count(), 0);
            let plan = mount
                .prepare_replacement(
                    &next,
                    "Main",
                    &mut tree,
                    &mut store,
                    options,
                    Default::default(),
                )
                .unwrap();
            assert!(matches!(plan, PreparedBundleUpdate::Presentation(_)));
            mount
                .publish_update(&mut tree, &mut store, Some(plan))
                .unwrap();
            assert_eq!(watch_count(&mount), 2);
        } else {
            assert_eq!(watch_count(&mount), 4);
            let key = if revision == 3 { 1 } else { 3 };
            assert_eq!(tree.text_content(child).unwrap().as_str(), key.to_string());
            if revision == 3 {
                assert_eq!(tree.style(child).unwrap().opacity, 0.5);
            }
            store
                .upsert_keyed_entry(table, i64::from(key).into(), UiValue::F64(0.75))
                .unwrap();
            mount.flush(&mut tree, &mut store).unwrap();
            for id in [spare, child] {
                assert_eq!(tree.style(id).unwrap().opacity, 0.75);
            }
        }
    }
}

#[test]
#[cfg(feature = "source")]
fn forwarded_rows_keep_the_live_invalidation_graph() {
    use super::{BundleMountOptions, UiValue};
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
component Label(value: Int) { text(f"{value}") }
component Item(value: Int) { Label(value: value) }
export component Main() { col { for item in items key item { Item(value: item) } } }
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("items");
    let items = |n: usize| UiValue::from((0..n as i64).map(UiValue::I64).collect::<Vec<_>>());
    assert!(store.set(path, items(10)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    // The scratch allocation belongs to this graph. Neither a fresh build nor
    // pending-work inheritance transfers it to the replacement graph.
    let dirty = mount.bundle.lifecycle.invalidation.as_mut().unwrap();
    let original = std::ptr::from_ref(dirty.edge_scratch.get_or_insert_with(Box::default).as_ref());
    for (n, high) in [(100, 100), (5, 100), (250, 250)] {
        assert!(store.set(path, items(n)));
        mount.flush(&mut tree, &mut store).unwrap();
        let dirty = mount.bundle.lifecycle.invalidation.as_ref().unwrap();
        assert!(std::ptr::eq(
            original,
            dirty.edge_scratch.as_deref().unwrap()
        ));
        assert_eq!(dirty.steps.live_len(), 2 * n);
        assert_eq!(dirty.steps.len(), 2 * high);
        assert_eq!(dirty.slots.len(), 2 * n);
        assert_eq!(dirty.vacant_values.len(), 2 * (high - n));
    }
}

#[cfg(all(test, feature = "source"))]
mod scoped_removal_tests {
    use super::*;
    use crate::runtime::mount::BundleMountOptions;

    fn graph(mount: &MountedBundle) -> &Invalidation {
        mount.bundle.lifecycle.invalidation.as_ref().unwrap()
    }

    fn scene(
        source: &str,
        inputs: &[(&str, crate::UiValue)],
    ) -> (UiTree, DataStore, MountedBundle) {
        let bundle = FretBundle::compile_single_module(source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths: Vec<_> = inputs
            .iter()
            .map(|(name, value)| {
                let path = store.path(name);
                assert!(store.set(path, value.clone()));
                path
            })
            .collect();
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        (tree, store, mount)
    }

    #[test]
    fn scoped_parameters_and_control_bindings_reuse_overflow_slots() {
        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
extern readonly shown: Bool
extern readonly left: Bool
extern readonly right: Bool
component Panel(a: Bool, b: Bool, c: Bool, d: Bool) {
    row(disabled: a || b || c || d) { text("content") }
}
export component Main() { col { if shown { Panel(a: left, b: right, c: left, d: right) } } }
"#,
            &[
                ("shown", true.into()),
                ("left", false.into()),
                ("right", true.into()),
            ],
        );
        let shown = store.path("shown");
        let sizes = |mount: &MountedBundle| {
            let regs = &graph(mount).registrations;
            (regs.values.slots.len(), regs.controls.slots.len())
        };
        let peak = sizes(&mount);
        assert!(peak.0 >= 4 && peak.1 >= 2, "{peak:?}");
        for _ in 0..32 {
            assert!(store.set(shown, false.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(graph(&mount).registrations.values.heads.is_empty());
            assert!(graph(&mount).registrations.controls.heads.is_empty());
            assert!(store.set(shown, true.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(sizes(&mount), peak);
        }
        let mut regs = Registrations::default();
        let id = mount.root();
        let mut cycle = || {
            for slot in 0..8 {
                regs.values.push(0, slot);
                regs.controls.push(id, (shown, "disabled".into()));
            }
            let mut values = regs.values.heads.remove(&0);
            let mut bindings = regs.controls.heads.remove(&id);
            for slot in (0..8).rev() {
                assert_eq!(regs.values.pop(&mut values), Some(slot));
                assert_eq!(
                    regs.controls.pop(&mut bindings),
                    Some((shown, "disabled".into()))
                );
            }
            assert_eq!((values, bindings), (None, None));
        };
        cycle();
        let stats = allocation_counter::measure(|| {
            for _ in 0..128 {
                cycle();
            }
        });
        assert_eq!(stats.bytes_total, 0, "{stats:?}");
    }

    #[test]
    fn reused_node_slots_do_not_inherit_the_previous_branch_reader() {
        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
extern readonly shown: Bool
extern readonly first: String
extern readonly second: String
export component Main() { col { if shown { text &a(first) } else { text &b(second) } } }
"#,
            &[
                ("shown", true.into()),
                ("first", "first".into()),
                ("second", "second".into()),
            ],
        );
        let [shown, first, second] = ["shown", "first", "second"].map(|name| store.path(name));
        let slot = mount.node_index(mount.named_node("a").unwrap()).unwrap();
        for flag in [false, true].into_iter().cycle().take(32) {
            assert!(store.set(shown, flag.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            let (name, active, retired) = if flag {
                ("a", first, second)
            } else {
                ("b", second, first)
            };
            let node = mount.named_node(name).unwrap();
            assert_eq!(mount.node_index(node), Some(slot));
            assert!(mount.reads_path(active));
            assert!(!mount.reads_path(retired));
            assert!(!store.bundle_changes.has_readers(retired));
            let graph = graph(&mount);
            let ordinal = graph.subscription.as_ref().unwrap().index(active).unwrap();
            assert_eq!(&*graph.path_readers[ordinal], &[Target::node(slot)]);
        }
    }

    #[test]
    fn repeated_admission_matches_seeded_style_and_reclaims_unclaimed_rows() {
        use crate::UiValue;
        let (mut tree, _, mount) = scene(
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col { for n in items key n {
    row(w: 50px) { text("hello", color: #224466) }
} } }"#,
            &[(
                "items",
                UiValue::from(vec![UiValue::I64(1), UiValue::I64(2)]),
            )],
        );
        let parent = mount.bundle.nodes[0].node;
        let before = tree.children(parent).to_vec();
        let len = tree.len();
        let seeds = || {
            (1..3).map(|i| {
                let node = &mount.bundle.nodes[i];
                (
                    (i == 2).then_some(0),
                    node.defaults.as_ref(),
                    node.initial.as_deref(),
                    false,
                )
            })
        };
        let mut batch = mount
            .spawn_display_batch(&mut tree, parent, 7, seeds())
            .unwrap();
        let (aborted, _) = batch.claim().unwrap();
        assert!(batch.finish().is_err());
        assert_eq!(tree.len(), len);
        assert_eq!(tree.children(parent), before);
        assert!(tree.kind(aborted).is_none());
        let mut batch = mount
            .spawn_display_batch(&mut tree, parent, 7, seeds())
            .unwrap();
        let mut roots = Vec::new();
        for _ in 0..7 {
            let (row, _) = batch.claim().unwrap();
            let (text, mask) = batch.claim().unwrap();
            assert_eq!(batch.tree().parent(text), Some(row));
            assert_eq!(
                batch.tree().kind(text),
                Some(&fret_core::NodeKind::Text("hello".into()))
            );
            assert_ne!(mask & Features::SEEDED_STYLE, 0);
            assert_ne!(mask & Features::SEEDED_FOREGROUND, 0);
            roots.push(row);
        }
        batch.finish().unwrap();
        tree.remove_child_subtrees(parent, &roots).unwrap();
        assert_eq!(tree.len(), len);
        assert_eq!(tree.children(parent), before);
    }

    #[test]
    fn incremental_edge_set_and_template_group_appends_grow_logarithmically() {
        use crate::UiValue;
        let mut edges = EdgeSet::<u32>::default();
        let mut edge_reallocs = 0usize;
        let mut prev_cap = edges.values.capacity();
        for round in 0u32..128 {
            let mut delta = EdgeSet::<u32>::default();
            for offset in 0u32..16 {
                delta.push(round * 16 + offset);
            }
            edges.patch(&delta, true);
            let cap = edges.values.capacity();
            if cap != prev_cap {
                edge_reallocs += 1;
                prev_cap = cap;
            }
        }
        assert_eq!(edges.len(), 128 * 16);
        assert!(
            edge_reallocs <= 16,
            "EdgeSet::patch reallocated {edge_reallocs} times over 128 incremental chunks"
        );

        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col { for n in items key n {
    row(w: 40px) { text(f"Row {n}") }
} } }"#,
            &[("items", UiValue::from(vec![UiValue::I64(0)]))],
        );
        let path = store.path("items");
        let mut list = vec![UiValue::I64(0)];
        let mut group_reallocs = 0usize;
        let mut prev_group_cap = mount
            .bundle
            .lifecycle
            .presentation_sites
            .template_group_capacity();
        for round in 1i64..=64 {
            for offset in 0..8 {
                list.push(UiValue::I64(round * 8 + offset));
            }
            assert!(store.set(path, UiValue::from(list.clone())));
            mount.flush(&mut tree, &mut store).unwrap();
            let cap = mount
                .bundle
                .lifecycle
                .presentation_sites
                .template_group_capacity();
            if cap != prev_group_cap {
                group_reallocs += 1;
                prev_group_cap = cap;
            }
        }
        assert!(
            group_reallocs <= 16,
            "Sites::add_nodes reallocated template group {group_reallocs} times over 64 appends"
        );
    }

    #[test]
    fn display_dependency_indices_match_full_linkage_and_release_edges() {
        use crate::UiValue;
        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
tokens Palette as ui { ink: Color = #123456 }
extern readonly items: List<Int>
extern readonly label: String
skin Card { bg: #223344
    when .hover { bg: #445566 } }
export component Main() {
    state count: Int = 1
    col { for item in items key item {
        row(skin: Card, w: 40px, h: 16dp, gap: 2px, pad: 1vw) {
            text(f"{item} {label} {count}", font_size: 1rem, color: #112233)
            frame(w: 4px, h: 4px, bg: #ffeedd)
            text("token", color: $ui.ink)
        }
    } }
}"#,
            &[
                (
                    "items",
                    UiValue::from(vec![UiValue::I64(1), UiValue::I64(2)]),
                ),
                ("label", "x".into()),
            ],
        );
        let link = |mount: &MountedBundle| {
            let mut link = Link {
                mount,
                tree: Some(&tree),
                store: None,
                slots: &graph(mount).slots,
                readers: Readers::default(),
                virtual_rows: Default::default(),
            };
            LINKED_PROPERTIES.set(0);
            link.link_nodes(
                1..mount.bundle.nodes.len(),
                &mut FxHashMap::default(),
                |_| {},
            );
            let mut registrations = Registrations::default();
            registrations.index(&link.readers);
            (
                (registrations.edge_heads(), registrations.edges.slots),
                LINKED_PROPERTIES.get(),
            )
        };
        let (fast, linked) = link(&mount);
        let readers = &graph(&mount).readers;
        assert!(!readers.pseudo.is_empty() && !readers.token_readers.is_empty());
        assert!(
            !readers.units[0].is_empty()
                && !readers.units[2].is_empty()
                && !readers.units[3].is_empty()
        );
        for node in mount.bundle.nodes.iter_mut() {
            node.detach_properties();
        }
        let (full, total) = link(&mount);
        assert!(linked < total);
        assert_eq!(fast.0, full.0);
        assert_eq!(fast.1, full.1);
        let path = store.path("items");
        assert!(store.set(path, UiValue::empty_list()));
        mount.flush(&mut tree, &mut store).unwrap();
        let graph = graph(&mount);
        assert!(graph.readers.units.iter().all(|edges| edges.is_empty()));
        assert!(graph.readers.pseudo.is_empty() && graph.readers.token_readers.is_empty());
        let remaining = graph.registrations.edge_heads();
        assert!(fast.0.keys().all(|target| !remaining.contains_key(target)));
    }

    #[test]
    fn inert_rows_skip_target_probes_and_clear_reused_slots() {
        use crate::UiValue;
        let items = UiValue::from((0..64).map(UiValue::I64).collect::<Vec<_>>());
        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
extern readonly items: List<Int>
extern readonly label: String
export component Main() { col { text(label); for n in items key n { row { frame(w: 4px); text("fixed") } } } }
"#,
            &[("items", items.clone()), ("label", "kept".into())],
        );
        let path = store.path("items");
        let peak = mount.bundle.nodes.live_len();
        for _ in 0..12 {
            let before = graph(&mount).registrations.probes;
            assert!(store.set(path, UiValue::empty_list()));
            mount.flush(&mut tree, &mut store).unwrap();
            let g = graph(&mount);
            assert_eq!(g.registrations.probes, before);
            assert_eq!(g.registrations.edge_heads().len(), 1);
            assert!(g.registrations.values.heads.is_empty());
            assert!(g.readers.keyed.targets.is_empty() && g.readers.keyed.rows.is_empty());
            assert!(
                g.registrations
                    .nodes
                    .iter()
                    .skip(2)
                    .all(|links| links.0 == 0)
            );
            assert_eq!(mount.bundle.nodes.live_len(), 2);
            assert!(store.set(path, items.clone()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(mount.bundle.nodes.len(), peak);
            assert_eq!(mount.bundle.nodes.live_len(), peak);
        }
    }

    #[test]
    fn keyed_retirement_unlinks_only_registered_edges_and_recycles_slots() {
        use crate::UiValue;
        let items = |n: i64| UiValue::from((0..n).map(UiValue::I64).collect::<Vec<_>>());
        for (count, rounds) in [(3000, 1), (100, 101)] {
            let (mut tree, mut store, mut mount) = scene(
                r#"@fret(1)
extern readonly items: List<Int>
extern readonly label: String
component Item(value: Int) {
    row(w: 40px, h: 16px, gap: 1px) { text(f"{value} {label}"); frame(w: 4px, h: 4px) }
}
export component Main() { col { text &persistent(label); for item in items key item { Item(value: item) } } }
"#,
                &[("items", items(count)), ("label", "start".into())],
            );
            let path = store.path("items");
            let label = store.path("label");
            let persistent = mount.named_node("persistent").unwrap();
            let cardinality = |mount: &MountedBundle| {
                let graph = graph(mount);
                (
                    graph.registrations.edges.slots.len(),
                    graph.registrations.edge_heads().len(),
                    graph.registrations.values.heads.len(),
                    graph.path_readers.len(),
                )
            };
            let peak = cardinality(&mount);
            assert!(peak.0 >= count as usize);
            let kept = count * 6 / 100;
            for cycle in 0..rounds {
                let prior = graph(&mount).registrations.released;
                LINKED_PROPERTIES.set(0);
                LINKED_INPUTS.set(0);
                assert!(store.set(path, items(kept)));
                let next = format!("sample {cycle}");
                assert!(store.set(label, next.as_str().into()));
                mount.flush(&mut tree, &mut store).unwrap();
                assert_eq!(LINKED_PROPERTIES.get(), 0);
                assert_eq!(LINKED_INPUTS.get(), 0);
                let released = graph(&mount).registrations.released - prior;
                assert_eq!(
                    released,
                    (peak.0 - 1) / count as usize * (count - kept) as usize
                );
                assert!(released > 0);
                assert_eq!(tree.text_content(persistent).unwrap().as_str(), next);
                assert_eq!(graph(&mount).steps.live_len(), kept as usize);
                assert!(store.set(path, items(count)));
                mount.flush(&mut tree, &mut store).unwrap();
                assert_eq!(cardinality(&mount), peak);
                assert!(graph(&mount).registrations.edges.vacant.is_none());
                assert_eq!(LINKED_PROPERTIES.get(), 0);
                assert_eq!(LINKED_INPUTS.get(), 2 * (count - kept) as usize);
            }
        }
    }

    #[test]
    fn scoped_query_and_control_registrations_follow_the_current_occupant() {
        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
extern readonly shown: Bool
extern readonly locked: Bool
export component Main() { col {
    if shown {
        col(w: 120px, h: 50px) @container(axis: .inline) {
            frame { when container.w > 100dp { w: 44px } }
            button &action(disabled: locked)
        }
    }
} }
"#,
            &[("shown", true.into()), ("locked", false.into())],
        );
        let path = store.path("shown");
        for _ in 0..8 {
            let id = mount.named_node("action").unwrap();
            let g = graph(&mount);
            assert!(mount.is_control_candidate(id));
            assert!(g.registrations.controls.heads.contains_key(&id));
            assert!(
                g.registrations
                    .edges
                    .heads
                    .keys()
                    .any(|t| t.kind() == TargetKind::Query)
            );
            assert!(store.set(path, false.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            let g = graph(&mount);
            assert!(!mount.is_control_candidate(id));
            assert!(mount.node_index(id).is_none());
            assert!(!mount.bundle.lifecycle.queries.has_subscribers());
            assert!(g.registrations.controls.heads.is_empty());
            assert!(g.control_readers.is_empty());
            assert!(g.registrations.edge_heads().is_empty());
            assert!(g.registrations.nodes.iter().all(|links| links.0 == 0));
            assert!(store.set(path, true.into()));
            mount.flush(&mut tree, &mut store).unwrap();
        }
    }

    #[test]
    fn removing_high_slots_after_the_last_query_leaves() {
        let source = r#"@fret(1)
extern readonly query: Bool
extern readonly expanded: Bool
export component Main() {
    col {
        if query {
            col(w: 120px, h: 50px) @container(axis: .inline) {
                frame { when container.w > 100px { w: 44px } }
            }
        }
        if expanded { NODES }
    }
}"#
        .replace("NODES", &"frame(w: 1px)\n".repeat(132));
        let (mut tree, mut store, mut mount) = scene(
            &source,
            &[("query", true.into()), ("expanded", false.into())],
        );
        assert!(mount.bundle.lifecycle.queries.has_subscribers());
        assert_eq!(graph(&mount).work.queries.levels[0].len(), 1);
        for (name, value) in [("query", false), ("expanded", true), ("expanded", false)] {
            let path = store.path(name);
            assert!(store.set(path, value.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(!mount.bundle.lifecycle.queries.has_subscribers());
            assert!(graph(&mount).edge_scratch.is_some());
            assert_eq!(mount.bundle.nodes.live_len(), if value { 133 } else { 1 });
        }
    }

    #[test]
    fn conditional_spacers_release_empty_parent_entries() {
        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
extern readonly shown: Bool
export component Main() { col { if shown { row { spacer } } } }
"#,
            &[("shown", false.into())],
        );
        let path = store.path("shown");
        for shown in [true, false].into_iter().cycle().take(64) {
            assert!(store.set(path, shown.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            let spacers = &graph(&mount).spacers;
            assert_eq!(spacers.parents.len(), usize::from(shown));
            assert_eq!(spacers.nodes.len(), usize::from(shown));
            assert!(spacers.parents.keys().all(|&id| tree.kind(id).is_some()));
        }
    }

    #[test]
    fn conditional_state_releases_paths_and_keeps_shared_readers() {
        let (mut tree, mut store, mut mount) = scene(
            r#"@fret(1)
extern readonly shown: Bool
extern readonly label: String
component Counter() {
    state hits: Int = 0
    text(f"{label} {hits}") { on click => set hits = hits + 1 }
}
export component Main() {
    col { text &persistent(label); if shown { Counter &counter() } }
}"#,
            &[("shown", true.into()), ("label", "start".into())],
        );
        let paths = ["shown", "label"].map(|name| store.path(name));
        let persistent = mount.named_node("persistent").unwrap();
        let mut retired = Vec::new();
        for cycle in 0..64 {
            let local = mount
                .scoped_state_path(mount.named_node("counter"), "hits", None)
                .unwrap();
            assert!(mount.reads_path(local));
            assert_eq!(graph(&mount).path_readers.len(), 3);
            retired.push(local);
            assert!(store.set(paths[0], false.into()));
            let label = format!("update {cycle}");
            assert!(store.set(paths[1], label.as_str().into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(graph(&mount).edge_scratch.is_some());
            assert_eq!(graph(&mount).path_readers.len(), 2);
            assert!(mount.reads_path(paths[1]));
            assert_eq!(tree.text_content(persistent).unwrap().as_str(), label);
            for &path in &retired {
                assert!(!mount.reads_path(path));
                assert!(!store.bundle_changes.has_readers(path));
            }
            assert!(store.set(paths[0], true.into()));
            mount.flush(&mut tree, &mut store).unwrap();
        }
    }
}
