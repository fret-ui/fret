//! Compiler-side projection of atlas metadata onto named image extents.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::{
    PackageManifest, blake3_128,
    json::{self, JsonValue},
};

const SEPARATOR: &str = ".atlas.json/";
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_ENTRIES: usize = 65_536;

pub(super) fn sub_uri(path: &str) -> Option<(&str, &str)> {
    let (stem, sprite) = path.split_once(SEPARATOR)?;
    let descriptor = path.get(..stem.len() + SEPARATOR.len() - 1)?;
    (!sprite.is_empty()).then_some((descriptor, sprite))
}

#[derive(Debug)]
pub(super) struct Atlas {
    pub(super) digest: [u8; 16],
    data: AtlasData,
}

#[derive(Debug)]
enum AtlasData {
    Unparsed(Vec<u8>),
    Sprites(Option<BTreeMap<String, (u32, u32)>>),
}

impl Atlas {
    pub(super) fn new(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() > MAX_JSON_BYTES {
            return None;
        }
        Some(Self {
            digest: blake3_128(&bytes),
            data: AtlasData::Unparsed(bytes),
        })
    }

    pub(super) fn sprite(&mut self, key: &str) -> Result<(u32, u32), &'static str> {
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
                    Some(meta) => Meta::deserialize(meta).ok()?.size,
                    None => None,
                };
                let mut pages = BTreeMap::new();
                for (key, frame) in BTreeMap::<String, PackedFrame>::deserialize(frames).ok()? {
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
                let pages = Vec::<PackedPage>::deserialize(pages).ok()?;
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
                let pages = Vec::<CookedPage>::deserialize(pages).ok()?;
                if pages.is_empty()
                    || pages.len() > MAX_ENTRIES
                    || pages.iter().any(|page| page.size.contains(&0))
                {
                    return None;
                }
                for (key, sprite) in BTreeMap::<String, CookedSprite>::deserialize(frames).ok()? {
                    let size = pages.get(usize::from(sprite.page))?.size;
                    insert(key, sprite.extent(size)?)?;
                }
            }
            _ => return None,
        }
        Some(sprites)
    }
}

pub(super) fn reference(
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

#[derive(Deserialize)]
struct Meta {
    size: Option<PixelSize>,
}

#[derive(Clone, Copy, Deserialize)]
struct PixelSize {
    w: u32,
    h: u32,
}

impl PixelSize {
    fn extent(self) -> [u32; 2] {
        [self.w, self.h]
    }
}

#[derive(Clone, Copy, Deserialize)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Rect {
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

#[derive(Deserialize)]
struct PackedPage {
    id: u32,
    width: u32,
    height: u32,
    frames: Vec<PackedFrame>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackedFrame {
    key: Option<String>,
    #[serde(default)]
    page: u32,
    page_size: Option<PixelSize>,
    frame: Rect,
    #[serde(default)]
    rotated: bool,
    trimmed: Option<bool>,
    source_size: Option<PixelSize>,
    sprite_source_size: Option<Rect>,
}

impl PackedFrame {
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

#[derive(Deserialize)]
struct CookedPage {
    size: [u32; 2],
}

#[derive(Deserialize)]
struct CookedSprite {
    page: u16,
    frame: Rect,
    source_size: [u32; 2],
    trim_offset: [u32; 2],
    rotated: bool,
}

impl CookedSprite {
    fn extent(&self, page: [u32; 2]) -> Option<[u32; 2]> {
        self.frame
            .untrimmed_extent(page, self.rotated, self.trim_offset, self.source_size)
    }
}
