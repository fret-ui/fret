//! Compiler-side projection of atlas metadata onto named image extents.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use fret_loader::MAX_ATLAS_JSON_BYTES;

use crate::{
    PackageManifest, blake3_128,
    json::{self, JsonValue, take_optional, take_required},
};

const SEPARATOR: &str = ".atlas.json/";
const MAX_ENTRIES: usize = 65_536;

pub(crate) fn sub_uri(path: &str) -> Option<(&str, &str)> {
    let (stem, sprite) = path.split_once(SEPARATOR)?;
    let descriptor = path.get(..stem.len() + SEPARATOR.len() - 1)?;
    (!sprite.is_empty()).then_some((descriptor, sprite))
}

#[derive(Debug)]
pub(crate) struct Atlas {
    pub(crate) digest: [u8; 16],
    data: AtlasData,
}

#[derive(Debug)]
enum AtlasData {
    Unparsed(Vec<u8>),
    Sprites(Option<BTreeMap<String, (u32, u32)>>),
}

impl Atlas {
    pub(crate) fn new(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() > MAX_ATLAS_JSON_BYTES {
            return None;
        }
        Some(Self {
            digest: blake3_128(&bytes),
            data: AtlasData::Unparsed(bytes),
        })
    }

    pub(crate) fn sprite(&mut self, key: &str) -> Result<(u32, u32), &'static str> {
        if let AtlasData::Unparsed(bytes) = &self.data {
            self.data = AtlasData::Sprites(Self::parse(bytes));
        }
        let AtlasData::Sprites(Some(sprites)) = &self.data else {
            return Err("missing or invalid atlas for sprite");
        };
        sprites.get(key).copied().ok_or("missing atlas sprite")
    }

    fn parse(bytes: &[u8]) -> Option<BTreeMap<String, (u32, u32)>> {
        let JsonValue::Object(mut fields) = json::parse(std::str::from_utf8(bytes).ok()?).ok()?
        else {
            return None;
        };
        let mut sprites = BTreeMap::new();
        let mut insert = |key: String, [width, height]: [u32; 2]| {
            (sprites.len() < MAX_ENTRIES
                && !key.is_empty()
                && sprites.insert(key, (width, height)).is_none())
            .then_some(())
        };
        match (
            fields.remove("pages"),
            fields.remove("frames"),
            fields.remove("sprites"),
        ) {
            (None, Some(frames), None) => {
                let default_size = match fields.remove("meta") {
                    Some(meta) => Meta::from_json(meta)?.size,
                    None => None,
                };
                let mut pages = BTreeMap::new();
                for (key, value) in frames.into_object().ok()? {
                    let frame = PackedFrame::from_json(value)?;
                    let size = frame.page_size.or(default_size)?.extent();
                    if pages
                        .insert(frame.page, size)
                        .is_some_and(|old| old != size)
                    {
                        return None;
                    }
                    insert(key, frame.extent(size)?)?;
                }
            }
            (Some(pages), None, None) => {
                let pages: Vec<_> = pages
                    .into_array()
                    .ok()?
                    .into_iter()
                    .map(PackedPage::from_json)
                    .collect::<Option<_>>()?;
                if pages.is_empty() || pages.len() > MAX_ENTRIES {
                    return None;
                }
                let mut page_ids = BTreeSet::new();
                for page in pages {
                    let size = [page.width, page.height];
                    if size.contains(&0) || !page_ids.insert(page.id) {
                        return None;
                    }
                    for frame in page.frames {
                        let extent = frame.extent(size)?;
                        insert(frame.key?, extent)?;
                    }
                }
            }
            (Some(pages), None, Some(frames)) => {
                let pages: Vec<_> = pages
                    .into_array()
                    .ok()?
                    .into_iter()
                    .map(CookedPage::from_json)
                    .collect::<Option<_>>()?;
                if pages.is_empty()
                    || pages.len() > MAX_ENTRIES
                    || pages.iter().any(|page| page.size.contains(&0))
                {
                    return None;
                }
                for (key, value) in frames.into_object().ok()? {
                    let sprite = CookedSprite::from_json(value)?;
                    let size = pages.get(usize::from(sprite.page))?.size;
                    insert(key, sprite.extent(size)?)?;
                }
            }
            _ => return None,
        }
        Some(sprites)
    }
}

pub(crate) fn reference(
    manifest: &PackageManifest,
    path: &str,
    (width, height): (u32, u32),
    descriptor: Option<[u8; 16]>,
) -> Vec<u8> {
    let mut bytes = b"\xfffret-atlas-sprite-v1\0".to_vec();
    bytes.extend_from_slice(manifest.name.as_bytes());
    bytes.push(0);
    for version in manifest.version {
        bytes.extend_from_slice(&version.to_le_bytes());
    }
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.push(u8::from(descriptor.is_some()));
    if let Some(digest) = descriptor {
        bytes.extend_from_slice(&digest);
    }
    bytes.extend_from_slice(path.as_bytes());
    bytes
}

fn u32_pair(value: JsonValue) -> Option<[u32; 2]> {
    let mut values = value.into_array().ok()?.into_iter();
    let pair = [
        values.next()?.into_u32().ok()?,
        values.next()?.into_u32().ok()?,
    ];
    values.next().is_none().then_some(pair)
}

struct Meta {
    size: Option<PixelSize>,
}

impl Meta {
    fn from_json(value: JsonValue) -> Option<Self> {
        let mut fields = value.into_object().ok()?;
        let size = match take_optional(&mut fields, "size") {
            Some(v) => Some(PixelSize::from_json(v)?),
            None => None,
        };
        Some(Self { size })
    }
}

#[derive(Clone, Copy)]
struct PixelSize {
    w: u32,
    h: u32,
}

impl PixelSize {
    fn from_json(value: JsonValue) -> Option<Self> {
        let mut fields = value.into_object().ok()?;
        Some(Self {
            w: take_required(&mut fields, "w").ok()?.into_u32().ok()?,
            h: take_required(&mut fields, "h").ok()?.into_u32().ok()?,
        })
    }

    fn extent(self) -> [u32; 2] {
        [self.w, self.h]
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Rect {
    fn from_json(value: JsonValue) -> Option<Self> {
        let mut fields = value.into_object().ok()?;
        Some(Self {
            x: take_required(&mut fields, "x").ok()?.into_u32().ok()?,
            y: take_required(&mut fields, "y").ok()?.into_u32().ok()?,
            w: take_required(&mut fields, "w").ok()?.into_u32().ok()?,
            h: take_required(&mut fields, "h").ok()?.into_u32().ok()?,
        })
    }

    fn visible(self, rotated: bool) -> [u32; 2] {
        if rotated {
            [self.h, self.w]
        } else {
            [self.w, self.h]
        }
    }

    fn fits(self, [width, height]: [u32; 2]) -> bool {
        self.w != 0
            && self.h != 0
            && self.x.checked_add(self.w).is_some_and(|end| end <= width)
            && self.y.checked_add(self.h).is_some_and(|end| end <= height)
    }

    fn untrimmed_extent(
        self,
        page: [u32; 2],
        rotated: bool,
        [x, y]: [u32; 2],
        source: [u32; 2],
    ) -> Option<[u32; 2]> {
        let [w, h] = self.visible(rotated);
        (self.fits(page) && Self { x, y, w, h }.fits(source)).then_some(source)
    }
}

struct PackedPage {
    id: u32,
    width: u32,
    height: u32,
    frames: Vec<PackedFrame>,
}

impl PackedPage {
    fn from_json(value: JsonValue) -> Option<Self> {
        let mut fields = value.into_object().ok()?;
        let frames = take_required(&mut fields, "frames")
            .ok()?
            .into_array()
            .ok()?
            .into_iter()
            .map(PackedFrame::from_json)
            .collect::<Option<_>>()?;
        Some(Self {
            id: take_required(&mut fields, "id").ok()?.into_u32().ok()?,
            width: take_required(&mut fields, "width").ok()?.into_u32().ok()?,
            height: take_required(&mut fields, "height").ok()?.into_u32().ok()?,
            frames,
        })
    }
}

struct PackedFrame {
    key: Option<String>,
    page: u32,
    page_size: Option<PixelSize>,
    frame: Rect,
    rotated: bool,
    trimmed: Option<bool>,
    source_size: Option<PixelSize>,
    sprite_source_size: Option<Rect>,
}

impl PackedFrame {
    fn from_json(value: JsonValue) -> Option<Self> {
        let mut fields = value.into_object().ok()?;
        let key = match take_optional(&mut fields, "key") {
            Some(v) => Some(v.into_string().ok()?),
            None => None,
        };
        let page = match fields.remove("page") {
            Some(v) => v.into_u32().ok()?,
            None => 0,
        };
        let page_size = match take_optional(&mut fields, "pageSize") {
            Some(v) => Some(PixelSize::from_json(v)?),
            None => None,
        };
        let frame = Rect::from_json(take_required(&mut fields, "frame").ok()?)?;
        let rotated = match fields.remove("rotated") {
            Some(v) => v.into_bool().ok()?,
            None => false,
        };
        let trimmed = match take_optional(&mut fields, "trimmed") {
            Some(v) => Some(v.into_bool().ok()?),
            None => None,
        };
        let source_size = match take_optional(&mut fields, "sourceSize") {
            Some(v) => Some(PixelSize::from_json(v)?),
            None => None,
        };
        let sprite_source_size = match take_optional(&mut fields, "spriteSourceSize") {
            Some(v) => Some(Rect::from_json(v)?),
            None => None,
        };
        Some(Self {
            key,
            page,
            page_size,
            frame,
            rotated,
            trimmed,
            source_size,
            sprite_source_size,
        })
    }

    fn extent(&self, page: [u32; 2]) -> Option<[u32; 2]> {
        let visible = self.frame.visible(self.rotated);
        let source = self.source_size.map_or(visible, PixelSize::extent);
        let offset = match self.sprite_source_size {
            Some(rect) if rect.visible(false) == visible => [rect.x, rect.y],
            Some(_) => return None,
            None => [0, 0],
        };
        let trimmed = visible != source || offset != [0, 0];
        if (trimmed || self.trimmed == Some(true))
            && (self.source_size.is_none() || self.sprite_source_size.is_none())
            || trimmed && self.trimmed == Some(false)
        {
            return None;
        }
        self.frame
            .untrimmed_extent(page, self.rotated, offset, source)
    }
}

struct CookedPage {
    size: [u32; 2],
}

impl CookedPage {
    fn from_json(value: JsonValue) -> Option<Self> {
        let mut fields = value.into_object().ok()?;
        Some(Self {
            size: u32_pair(take_required(&mut fields, "size").ok()?)?,
        })
    }
}

struct CookedSprite {
    page: u16,
    frame: Rect,
    source_size: [u32; 2],
    trim_offset: [u32; 2],
    rotated: bool,
}

impl CookedSprite {
    fn from_json(value: JsonValue) -> Option<Self> {
        let mut fields = value.into_object().ok()?;
        Some(Self {
            page: take_required(&mut fields, "page").ok()?.into_u16().ok()?,
            frame: Rect::from_json(take_required(&mut fields, "frame").ok()?)?,
            source_size: u32_pair(take_required(&mut fields, "source_size").ok()?)?,
            trim_offset: u32_pair(take_required(&mut fields, "trim_offset").ok()?)?,
            rotated: take_required(&mut fields, "rotated")
                .ok()?
                .into_bool()
                .ok()?,
        })
    }

    fn extent(&self, page: [u32; 2]) -> Option<[u32; 2]> {
        self.frame
            .untrimmed_extent(page, self.rotated, self.trim_offset, self.source_size)
    }
}
