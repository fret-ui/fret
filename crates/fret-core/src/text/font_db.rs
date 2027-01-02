//! Ordered font sources and immutable render-time font resolution.
use super::{Blob, GenericFamily, GlyphFont, cache};
use fret_render::{
    BitmapFontError, BmFontDesc, FontInstanceKey, FontResolver, FontScope, FontSource,
    GridBitmapFontDesc, compile_bmfont_sfnt, compile_grid_bitmap_font_sfnt, extract_ttc_face,
};
use parley::{
    FontContext,
    fontique::{Collection, CollectionOptions, FamilyId, Script, SourceCache},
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
    /// The bitmap font descriptor or atlas could not be compiled.
    #[error(transparent)]
    Bitmap(#[from] BitmapFontError),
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

    /// Compiles an AngelCode BMFont text descriptor (`.fnt`) and its RGBA8 atlas pages into
    /// an in-memory OpenType bitmap font (`EBLC`/`EBDT` or `CBLC`/`CBDT`) and adds it to the set.
    pub fn try_with_bmfont(mut self, desc: &BmFontDesc<'_>) -> Result<Self, FontRegistrationError> {
        self.try_push_bmfont(desc)?;
        Ok(self)
    }

    /// Compiles an AngelCode BMFont into the set and returns its registered face metadata.
    pub fn try_push_bmfont(
        &mut self,
        desc: &BmFontDesc<'_>,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        let sfnt = compile_bmfont_sfnt(desc)?;
        self.push_standalone(Blob::new(Arc::new(sfnt)), 0)
    }

    /// Compiles a monospace grid spritesheet into an in-memory OpenType bitmap font
    /// (`EBLC`/`EBDT` or `CBLC`/`CBDT`) and adds it to the set.
    pub fn try_with_grid_font(
        mut self,
        desc: &GridBitmapFontDesc<'_>,
    ) -> Result<Self, FontRegistrationError> {
        self.try_push_grid_font(desc)?;
        Ok(self)
    }

    /// Compiles a monospace grid bitmap font into the set and returns its registered face metadata.
    pub fn try_push_grid_font(
        &mut self,
        desc: &GridBitmapFontDesc<'_>,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        let sfnt = compile_grid_bitmap_font_sfnt(desc)?;
        self.push_standalone(Blob::new(Arc::new(sfnt)), 0)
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

    /// Whether this database includes native system fonts.
    pub(super) fn uses_system_fonts(&self) -> bool {
        self.system_fonts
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

/// Platform-standard monochrome symbol and color emoji fallback families.
///
/// Appended strictly after authored families, general fallbacks, and generic UI
/// families so missing geometric and dingbat UI glyphs (such as `▸`, `★`, `✓`)
/// resolve cleanly without shadowing primary Latin, CJK, or monospace faces.
pub(super) const PLATFORM_SYMBOL_FALLBACKS: &[&str] = if cfg!(target_os = "windows") {
    &["Segoe UI Symbol", "Segoe UI Emoji"]
} else if cfg!(target_os = "macos") {
    &["Apple Symbols", "Apple Color Emoji"]
} else {
    &[
        "Noto Sans Symbols 2",
        "Noto Sans Symbols",
        "Noto Color Emoji",
    ]
};

/// Platform-standard UI sans, monochrome symbol, and color emoji tail families
/// appended to `system-ui`, `ui-sans-serif`, and `sans-serif` when system fonts
/// are enabled.
const PLATFORM_UI_TAIL_FALLBACKS: &[&str] = if cfg!(target_os = "windows") {
    &["Segoe UI", "Segoe UI Symbol", "Segoe UI Emoji"]
} else if cfg!(target_os = "macos") {
    &[".SF NS", "SF Pro", "Apple Symbols", "Apple Color Emoji"]
} else {
    &[
        "Noto Sans",
        "Noto Sans Symbols 2",
        "Noto Sans Symbols",
        "DejaVu Sans",
        "Noto Color Emoji",
    ]
};

fn install_system_ui_aliases(fonts: &mut Collection) {
    let ui_names: &[&str] = if cfg!(target_os = "macos") {
        &[".SF NS", "SF Pro"]
    } else if cfg!(target_os = "windows") {
        &["Segoe UI"]
    } else {
        &["Noto Sans", "DejaVu Sans"]
    };
    let mono_names: &[&str] = if cfg!(target_os = "macos") {
        &[".SF NS Mono", "SF Mono"]
    } else if cfg!(target_os = "windows") {
        &["Cascadia Mono"]
    } else {
        &[]
    };
    for (generic, fallback, names) in [
        (GenericFamily::SystemUi, GenericFamily::SansSerif, ui_names),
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
        let mut ids = SmallVec::<[FamilyId; 8]>::new();
        if let Some(preferred) = names.iter().find_map(|name| fonts.family_id(name)) {
            ids.push(preferred);
        }
        for id in fonts.generic_families(fallback) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if !ids.is_empty() {
            fonts.append_generic_families(generic, ids.into_iter());
        }
    }

    let mut ui_tail_ids = SmallVec::<[FamilyId; 8]>::new();
    for name in PLATFORM_UI_TAIL_FALLBACKS {
        if let Some(id) = fonts.family_id(name)
            && !ui_tail_ids.contains(&id)
        {
            ui_tail_ids.push(id);
        }
    }
    if !ui_tail_ids.is_empty() {
        for generic in [
            GenericFamily::SystemUi,
            GenericFamily::UiSansSerif,
            GenericFamily::SansSerif,
        ] {
            // `Collection::append_generic_families` writes into the override map, which
            // fontique iterates ahead of system defaults. Rebuild the full list with the
            // existing families first so primary UI fonts are never shadowed.
            let mut families: SmallVec<[FamilyId; 8]> = fonts.generic_families(generic).collect();
            let before = families.len();
            for &id in &ui_tail_ids {
                if !families.contains(&id) {
                    families.push(id);
                }
            }
            if families.len() != before {
                fonts.set_generic_families(generic, families.into_iter());
            }
        }
    }

    // Prime only Common (`Zyyy`) with monochrome symbol + emoji fallbacks (zero OS
    // script-fallback cost since `Zyyy` has no sample). Never touch `Hani`, so OS
    // neutral Han fallback stays lazy and unpoisoned.
    let mut symbol_tail_ids = SmallVec::<[FamilyId; 4]>::new();
    for name in PLATFORM_SYMBOL_FALLBACKS {
        if let Some(id) = fonts.family_id(name)
            && !symbol_tail_ids.contains(&id)
        {
            symbol_tail_ids.push(id);
        }
    }
    if !symbol_tail_ids.is_empty() {
        fonts.set_fallbacks(Script::from_bytes(*b"Zyyy"), symbol_tail_ids.into_iter());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{
        BitmapAtlasPage, BmFontDesc, GridBitmapFontDesc, ParagraphShapeRequest, ShapedParagraph,
        TextLayoutCache, TextStyle,
    };

    fn make_atlas(color: [u8; 4]) -> Vec<u8> {
        let mut rgba = vec![0u8; 16 * 8 * 4];
        for y in 1..7 {
            for x in 1..7 {
                let i = (y * 16 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&color);
                let j = (y * 16 + x + 8) * 4;
                rgba[j..j + 4].copy_from_slice(&color);
            }
        }
        rgba
    }

    #[test]
    fn font_registration_error_remains_copy() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<FontRegistrationError>();
        assert_copy::<crate::text::BitmapFontError>();
    }

    #[test]
    fn font_set_grid_and_bmfont_shape_through_parley_with_kerning() {
        let white = make_atlas([255, 255, 255, 255]);
        let gold = make_atlas([255, 200, 32, 255]);

        let mut set = FontSet::new();
        let grid_face = set
            .try_push_grid_font(&GridBitmapFontDesc::new(
                "Retro8",
                BitmapAtlasPage::new(16, 8, &white),
                [8, 8],
                "AB",
                8,
            ))
            .unwrap();
        assert_eq!(grid_face.family_name(), Some("Retro8"));
        assert!(!grid_face.is_color_font());

        let fnt = r#"
info face="GoldBM" size=8
common lineHeight=8 base=7 scaleW=16 scaleH=8 pages=1
page id=0 file="gold.png"
chars count=2
char id=65 x=0 y=0 width=8 height=8 xoffset=0 yoffset=0 xadvance=8 page=0
char id=66 x=8 y=0 width=8 height=8 xoffset=0 yoffset=0 xadvance=8 page=0
kernings count=1
kerning first=65 second=66 amount=-2
"#;
        let bm_face = set
            .try_push_bmfont(&BmFontDesc::new(fnt, &[BitmapAtlasPage::new(16, 8, &gold)]))
            .unwrap();
        assert_eq!(bm_face.family_name(), Some("GoldBM"));
        assert!(bm_face.is_color_font());

        let mut cache = TextLayoutCache::new();
        cache.mount_font_set(set);

        let grid_style = TextStyle {
            font_family: "Retro8".into(),
            font_size: crate::layout::Length::Px(8.0),
            ..TextStyle::default()
        };
        let mut para_grid = ShapedParagraph::default();
        cache.shape_paragraph(
            &ParagraphShapeRequest::new("AB", grid_style),
            &mut para_grid,
        );
        assert_eq!(para_grid.glyphs().len(), 2);
        assert!(
            (para_grid.width() - 16.0).abs() < 0.01,
            "grid width={}",
            para_grid.width()
        );

        let bm_style = TextStyle {
            font_family: "GoldBM".into(),
            font_size: crate::layout::Length::Px(8.0),
            ..TextStyle::default()
        };
        let mut para_bm = ShapedParagraph::default();
        cache.shape_paragraph(&ParagraphShapeRequest::new("AB", bm_style), &mut para_bm);
        assert_eq!(para_bm.glyphs().len(), 2);
        // 8 + 8 - 2 kerning = 14px exact!
        assert!(
            (para_bm.width() - 14.0).abs() < 0.01,
            "kerned bmfont width={}",
            para_bm.width()
        );
    }
}
