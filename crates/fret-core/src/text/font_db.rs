//! Ordered font sources and immutable render-time font resolution.
use super::{Blob, GenericFamily, GlyphFont, cache};
use fret_render::{FontInstanceKey, FontResolver, FontScope, FontSource, extract_ttc_face};
use parley::{
    FontContext,
    fontique::{Collection, CollectionOptions, FamilyId, SourceCache},
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Failure to register one explicitly selected face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FontRegistrationError {
    /// The SFNT directory or requested collection index is invalid.
    #[error(transparent)]
    Ttc(#[from] fret_render::TtcError),
    /// The selected face has no usable family or font metadata.
    #[error("no usable font face")]
    NoValidFace,
}

/// Metadata for a single registered face. Does not retain its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredFontFace {
    family_name: Option<SmolStr>,
    face_index: u32,
    instance_key: FontInstanceKey,
    color: bool,
}

impl RegisteredFontFace {
    /// Family name reported by the active collection.
    pub fn family_name(&self) -> Option<&str> {
        self.family_name.as_deref()
    }

    /// Index in the original input, before extraction to standalone face zero.
    pub fn face_index(&self) -> u32 {
        self.face_index
    }

    /// Identity of the standalone face without synthesis or variation overrides.
    pub fn instance_key(&self) -> FontInstanceKey {
        self.instance_key
    }

    /// Whether the selected face contains supported color glyph tables.
    pub fn is_color_font(&self) -> bool {
        self.color
    }
}

// Only copy borrowed input if it is already a standalone font.
pub(super) fn single_face<T: AsRef<[u8]>>(
    data: T,
    index: u32,
    standalone: impl FnOnce(T) -> Blob<u8>,
) -> Result<Blob<u8>, FontRegistrationError> {
    Ok(match extract_ttc_face(data.as_ref(), index)? {
        Cow::Borrowed(_) => standalone(data),
        Cow::Owned(bytes) => Blob::new(Arc::new(bytes)),
    })
}

pub(super) fn copy_blob(bytes: &[u8]) -> Blob<u8> {
    Blob::new(Arc::new(bytes.to_vec()))
}

/// Ordered group of shared font sources that can be unloaded together.
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct FontSet(Arc<Vec<Blob<u8>>>);

impl FontSet {
    /// Creates an empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds all faces in a shared blob. Unusable faces are ignored on mount.
    pub fn with_blob(mut self, data: Blob<u8>) -> Self {
        Arc::make_mut(&mut self.0).push(data);
        self
    }

    /// Copies the input and adds all its faces.
    pub fn with_bytes(self, bytes: &[u8]) -> Self {
        self.with_blob(copy_blob(bytes))
    }

    /// Validates and retains only the selected face, sharing standalone input.
    pub fn try_with_face(
        mut self,
        data: Blob<u8>,
        face_index: u32,
    ) -> Result<Self, FontRegistrationError> {
        self.try_push_face(data, face_index)?;
        Ok(self)
    }

    /// Validates and copies only the selected face.
    pub fn try_with_face_bytes(
        mut self,
        bytes: &[u8],
        face_index: u32,
    ) -> Result<Self, FontRegistrationError> {
        self.try_push_face_bytes(bytes, face_index)?;
        Ok(self)
    }

    /// Adds a single face and returns its metadata, sharing standalone input.
    /// An invalid face leaves the set unchanged.
    pub fn try_push_face(
        &mut self,
        data: Blob<u8>,
        face_index: u32,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        self.push_standalone(
            single_face(data, face_index, std::convert::identity)?,
            face_index,
        )
    }

    /// Copies only the requested face and returns its metadata.
    /// An invalid face leaves the set unchanged.
    pub fn try_push_face_bytes(
        &mut self,
        bytes: &[u8],
        face_index: u32,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        self.push_standalone(single_face(bytes, face_index, copy_blob)?, face_index)
    }

    fn push_standalone(
        &mut self,
        data: Blob<u8>,
        face_index: u32,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        let face = register_standalone(&mut collection(false), &data, face_index)?;
        Arc::make_mut(&mut self.0).push(data);
        Ok(face)
    }

    /// Number of entries, counting a whole collection as one entry.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no sources have been added.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn install(&self, fonts: &mut Collection) -> usize {
        self.0
            .iter()
            .map(|data| register_fonts(fonts, data).count)
            .sum()
    }
}

/// Opaque mount generation. Replacing a set preserves its handle and priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontSetId(u64);

impl FontSetId {
    // A process-wide generation prevents stale or foreign handles from matching.
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug)]
enum Registration {
    Permanent(Blob<u8>),
    Mounted(FontSet),
}

/// Replayable source of truth for the fonts in a text layout cache.
#[derive(Default, Debug)]
pub struct FontDatabase {
    system_fonts: bool,
    // Preserve the original fallback order even when registrations and mounts interleave.
    entries: BTreeMap<FontSetId, Registration>,
}

impl FontDatabase {
    /// Starts without native font discovery or application fonts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Includes native fonts when constructing or rebuilding the collection.
    #[cfg(all(feature = "system-fonts", not(target_arch = "wasm32")))]
    pub fn with_system_fonts() -> Self {
        Self {
            system_fonts: true,
            ..Self::new()
        }
    }

    /// Appends a set after the existing sources.
    pub fn mount_font_set(&mut self, set: FontSet) -> FontSetId {
        let id = FontSetId::next();
        self.entries.insert(id, Registration::Mounted(set));
        id
    }

    /// Replaces a mounted set in place, returning false for an unknown generation.
    pub fn replace_font_set(&mut self, id: FontSetId, set: FontSet) -> bool {
        let Some(Registration::Mounted(current)) = self.entries.get_mut(&id) else {
            return false;
        };
        *current = set;
        true
    }

    /// Removes a mounted set, returning false for an unknown generation.
    pub fn unmount_font_set(&mut self, id: FontSetId) -> bool {
        if !self.contains_font_set(id) {
            return false;
        }
        self.entries.remove(&id);
        true
    }

    /// Whether this database still owns the mount.
    pub fn contains_font_set(&self, id: FontSetId) -> bool {
        matches!(self.entries.get(&id), Some(Registration::Mounted(_)))
    }

    /// Number of live mounts, excluding permanent registrations.
    pub fn font_set_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| matches!(entry, Registration::Mounted(_)))
            .count()
    }

    pub(super) fn context(&self) -> FontContext {
        let mut collection = collection(self.system_fonts);
        for entry in self.entries.values() {
            match entry {
                Registration::Permanent(data) => {
                    register_fonts(&mut collection, data);
                }
                Registration::Mounted(set) => {
                    set.install(&mut collection);
                }
            }
        }
        FontContext {
            collection,
            source_cache: SourceCache::new_shared(),
        }
    }

    fn retain_permanent(&mut self, data: Blob<u8>) {
        self.entries
            .insert(FontSetId::next(), Registration::Permanent(data));
    }

    pub(super) fn register_blob(&mut self, fonts: &mut Collection, data: Blob<u8>) -> usize {
        let count = register_fonts(fonts, &data).count;
        if count != 0 {
            self.retain_permanent(data);
        }
        count
    }

    pub(super) fn register_face(
        &mut self,
        fonts: &mut Collection,
        data: Blob<u8>,
        face_index: u32,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        let face = register_standalone(fonts, &data, face_index)?;
        self.retain_permanent(data);
        Ok(face)
    }
}

fn register_standalone(
    fonts: &mut Collection,
    data: &Blob<u8>,
    face_index: u32,
) -> Result<RegisteredFontFace, FontRegistrationError> {
    let registered = register_fonts(fonts, data);
    let family = registered
        .family
        .ok_or(FontRegistrationError::NoValidFace)?;
    Ok(RegisteredFontFace {
        family_name: fonts.family_name(family).map(SmolStr::new),
        face_index,
        instance_key: FontInstanceKey::from_parts(data.as_ref(), 0, &[], false, None),
        color: registered.color,
    })
}

fn collection(system_fonts: bool) -> Collection {
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts,
    });
    if system_fonts {
        install_system_ui_aliases(&mut collection);
    }
    collection
}

fn install_system_ui_aliases(fonts: &mut Collection) {
    let mono_names: &[&str] = if cfg!(target_os = "macos") {
        &[".SF NS Mono", "SF Mono"]
    } else if cfg!(target_os = "windows") {
        &["Cascadia Mono"]
    } else {
        &[]
    };
    for (generic, fallback, names) in [
        (
            GenericFamily::SystemUi,
            GenericFamily::SansSerif,
            &["SF Pro"][..],
        ),
        (GenericFamily::UiSansSerif, GenericFamily::SystemUi, &[][..]),
        (
            GenericFamily::UiMonospace,
            GenericFamily::Monospace,
            mono_names,
        ),
    ] {
        if fonts.generic_families(generic).next().is_some() {
            continue;
        }
        if let Some(preferred) = names.iter().find_map(|name| fonts.family_id(name)) {
            fonts.append_generic_families(generic, std::iter::once(preferred));
        }
        let fallback_ids: SmallVec<[_; 4]> = fonts.generic_families(fallback).collect();
        fonts.append_generic_families(generic, fallback_ids.into_iter());
    }
}

const FALLBACK_GENERICS: [GenericFamily; 5] = [
    GenericFamily::SystemUi,
    GenericFamily::UiSansSerif,
    GenericFamily::SansSerif,
    GenericFamily::UiMonospace,
    GenericFamily::Monospace,
];

#[derive(Default)]
struct RegistrationInfo {
    count: usize,
    family: Option<FamilyId>,
    color: bool,
}

fn register_fonts(fonts: &mut Collection, data: &Blob<u8>) -> RegistrationInfo {
    let registered = fonts.register_fonts(data.clone(), None);
    let count = registered.iter().map(|(_, faces)| faces.len()).sum();
    if count == 0 {
        return RegistrationInfo::default();
    }
    for generic in FALLBACK_GENERICS {
        let mut families = SmallVec::<[_; 4]>::new();
        for id in fonts
            .generic_families(generic)
            .chain(registered.iter().map(|(id, _)| *id))
        {
            if !families.contains(&id) {
                families.push(id);
            }
        }
        fonts.set_generic_families(generic, families.into_iter());
    }
    let mut color_families: SmallVec<[_; 4]> =
        fonts.generic_families(GenericFamily::Emoji).collect();
    let family = registered.first().map(|(id, _)| *id);
    let mut color = false;
    for (family, faces) in registered {
        if faces
            .iter()
            .any(|face| cache::color_face(data, face.index()))
        {
            color = true;
            if !color_families.contains(&family) {
                color_families.push(family);
            }
        }
    }
    if !color_families.is_empty() {
        fonts.set_generic_families(GenericFamily::Emoji, color_families.into_iter());
    }
    RegistrationInfo {
        count,
        family,
        color,
    }
}

const FONT_PAGE_SIZE: usize = 64;

/// Paged immutable-prefix storage for interned glyph font instances.
/// Full pages are frozen behind `Arc<[GlyphFont]>` so cloning snapshots across many
/// font sizes (including automatic `opsz`) stays O(1) per intern instead of O(N).
#[derive(Clone, Debug, Default)]
pub(super) struct FontInstancePages {
    full: smallvec::SmallVec<[Arc<[GlyphFont]>; 4]>,
    tail: Arc<Vec<GlyphFont>>,
    len: usize,
}

impl FontInstancePages {
    pub(super) fn push(&mut self, font: GlyphFont) -> u32 {
        assert!(self.len <= u32::MAX as usize, "font IDs exhausted");
        let id = self.len as u32;
        if self.tail.len() == FONT_PAGE_SIZE {
            let page = std::mem::take(Arc::make_mut(&mut self.tail));
            self.full.push(Arc::from(page));
            self.tail = Arc::new(Vec::with_capacity(FONT_PAGE_SIZE));
        }
        Arc::make_mut(&mut self.tail).push(font);
        self.len += 1;
        id
    }

    pub(super) fn get(&self, id: usize) -> Option<&GlyphFont> {
        let page = id / FONT_PAGE_SIZE;
        let slot = id % FONT_PAGE_SIZE;
        if let Some(frozen) = self.full.get(page) {
            frozen.get(slot)
        } else if page == self.full.len() {
            self.tail.get(slot)
        } else {
            None
        }
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Immutable, lock-free resolver for all IDs issued at capture time.
/// Holding a snapshot pins those fonts even after the owning cache is dropped.
/// Capture it after shaping or extracting all draw lists it will resolve.
/// New instances can be interned in the same scope after capture.
#[derive(Clone, Debug)]
pub struct FontSnapshot {
    scope: FontScope,
    instances: FontInstancePages,
}

impl FontSnapshot {
    pub(super) fn new(scope: FontScope, instances: &FontInstancePages) -> Self {
        Self {
            scope,
            instances: instances.clone(),
        }
    }

    /// Namespace and revision at capture time. A later list with the same scope
    /// can reference newer IDs, so capture the snapshot after extracting the list.
    pub fn font_scope(&self) -> FontScope {
        self.scope
    }

    /// Looks up an instance captured in this snapshot.
    pub fn font(&self, id: u32) -> Option<&GlyphFont> {
        self.instances.get(id as usize)
    }

    /// Number of captured instances.
    pub fn len(&self) -> usize {
        self.instances.len()
    }

    /// Whether there are no captured instances.
    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }
}

impl FontResolver for FontSnapshot {
    fn resolve_font(&self, id: u32) -> Option<FontSource<'_>> {
        self.font(id).map(GlyphFont::source)
    }

    fn resolve_font_key(&self, id: u32) -> Option<FontInstanceKey> {
        self.font(id).map(GlyphFont::instance_key)
    }
}
