//! Pure-Rust OpenType bitmap SFNT compiler for AngelCode BMFont (`.fnt`) and monospace grid fonts.
//!
//! Compiles pixel-art bitmap fonts into minimal, standards-compliant in-memory SFNT fonts
//! (`head`, `hhea`, `maxp`, `OS/2`, `hmtx`, `cmap`, `name`, `post`, optional `kern`, plus
//! `EBLC`/`EBDT` for alpha masks or `CBLC`/`CBDT` for multi-color BGRA bitmaps) so they flow
//! through Parley, HarfRust, Skrifa, and Fret's GPU/CPU glyph pipelines without any parallel
//! shaping path or `DrawList` ABI changes.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// Pixel encoding selected when compiling a bitmap font into OpenType tables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BitmapFontColorMode {
    /// Emits an 8-bit alpha mask (`EBLC`/`EBDT`) when all visible glyph pixels are pure white
    /// (`RGB == 255`), allowing UI `color` tinting; otherwise emits 32-bit premultiplied BGRA
    /// (`CBLC`/`CBDT`) to preserve multi-color pixel art.
    #[default]
    Auto,
    /// Forces an 8-bit grayscale alpha mask (`EBLC`/`EBDT`) sourced from the RGBA alpha channel.
    AlphaMask,
    /// Forces a 32-bit premultiplied BGRA color bitmap (`CBLC`/`CBDT`).
    ColorBgra,
}

/// Failure while parsing or compiling a bitmap font into OpenType SFNT bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BitmapFontError {
    /// The resolved font family name is empty.
    EmptyFamilyName,
    /// Image, tile, or strike dimensions are zero, out of range, or do not match the RGBA buffer.
    InvalidDimensions,
    /// The input produced no renderable character mappings.
    EmptyCharset,
    /// The AngelCode `.fnt` text descriptor is malformed or references a missing atlas page.
    InvalidBmFont(String),
    /// The glyph table exceeds OpenType's 16-bit glyph index limit.
    TooManyGlyphs,
}

impl fmt::Display for BitmapFontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFamilyName => f.write_str("bitmap font family name must not be empty"),
            Self::InvalidDimensions => {
                f.write_str("invalid bitmap atlas, tile, or strike dimensions")
            }
            Self::EmptyCharset => f.write_str("bitmap font must map at least one character"),
            Self::InvalidBmFont(msg) => write!(f, "invalid BMFont descriptor: {msg}"),
            Self::TooManyGlyphs => f.write_str("bitmap font exceeds 65534 glyphs"),
        }
    }
}

impl std::error::Error for BitmapFontError {}

/// Borrowed straight-alpha RGBA8 atlas image (`width * height * 4` bytes, top-to-bottom).
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct BitmapAtlasPage<'a> {
    /// Atlas width in pixels.
    pub width: u32,
    /// Atlas height in pixels.
    pub height: u32,
    /// Tightly packed straight RGBA8 pixel bytes.
    pub rgba: &'a [u8],
}

impl<'a> BitmapAtlasPage<'a> {
    /// Creates an RGBA8 atlas page view.
    pub const fn new(width: u32, height: u32, rgba: &'a [u8]) -> Self {
        Self {
            width,
            height,
            rgba,
        }
    }

    fn validate(&self) -> Result<(), BitmapFontError> {
        if self.width == 0 || self.height == 0 {
            return Err(BitmapFontError::InvalidDimensions);
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(BitmapFontError::InvalidDimensions)?;
        if self.rgba.len() < expected {
            return Err(BitmapFontError::InvalidDimensions);
        }
        Ok(())
    }

    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.rgba[idx],
            self.rgba[idx + 1],
            self.rgba[idx + 2],
            self.rgba[idx + 3],
        ]
    }
}

/// Descriptor for compiling a monospace grid spritesheet into an OpenType bitmap font.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct GridBitmapFontDesc<'a> {
    /// Font family name exposed to Parley and `.fret` `font_family`.
    pub family: &'a str,
    /// Source RGBA8 grid atlas image.
    pub page: BitmapAtlasPage<'a>,
    /// Fixed `[width, height]` of each tile in pixels (each in `1..=255`).
    pub tile_size: [u32; 2],
    /// Characters laid out left-to-right, top-to-bottom across the grid.
    pub charset: &'a str,
    /// Distance in pixels from the top of a tile to the typographic baseline.
    pub baseline: u32,
    /// Vertical line height in pixels. Zero defaults to `tile_size[1]`.
    pub line_height: u32,
    /// Horizontal advance width in pixels. Zero defaults to `tile_size[0]`.
    pub advance: u32,
    /// Controls whether output uses an alpha mask (`EBDT`) or color BGRA (`CBDT`).
    pub color_mode: BitmapFontColorMode,
}

impl<'a> GridBitmapFontDesc<'a> {
    /// Creates a monospace grid descriptor with default line height (`tile_size[1]`),
    /// advance (`tile_size[0]`), and automatic color/alpha detection.
    pub const fn new(
        family: &'a str,
        page: BitmapAtlasPage<'a>,
        tile_size: [u32; 2],
        charset: &'a str,
        baseline: u32,
    ) -> Self {
        Self {
            family,
            page,
            tile_size,
            charset,
            baseline,
            line_height: tile_size[1],
            advance: tile_size[0],
            color_mode: BitmapFontColorMode::Auto,
        }
    }

    /// Overrides the vertical line height in pixels.
    #[must_use]
    pub const fn with_line_height(mut self, line_height: u32) -> Self {
        self.line_height = line_height;
        self
    }

    /// Overrides the horizontal advance width in pixels.
    #[must_use]
    pub const fn with_advance(mut self, advance: u32) -> Self {
        self.advance = advance;
        self
    }

    /// Selects the output color/mask encoding.
    #[must_use]
    pub const fn with_color_mode(mut self, color_mode: BitmapFontColorMode) -> Self {
        self.color_mode = color_mode;
        self
    }
}

/// Descriptor for compiling an AngelCode BMFont text file (`.fnt`) and its RGBA8 atlas pages.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct BmFontDesc<'a> {
    /// Optional family name override. When `None`, uses `info face="..."` from the `.fnt` text.
    pub family: Option<&'a str>,
    /// AngelCode BMFont text format content (`info`, `common`, `page`, `char`, optional `kerning`).
    pub fnt_text: &'a str,
    /// Caller-supplied RGBA8 atlas pages indexed by BMFont `page` ID.
    pub pages: &'a [BitmapAtlasPage<'a>],
    /// Controls whether output uses an alpha mask (`EBDT`) or color BGRA (`CBDT`).
    pub color_mode: BitmapFontColorMode,
}

impl<'a> BmFontDesc<'a> {
    /// Creates a BMFont descriptor using the family name embedded in `fnt_text`.
    pub const fn new(fnt_text: &'a str, pages: &'a [BitmapAtlasPage<'a>]) -> Self {
        Self {
            family: None,
            fnt_text,
            pages,
            color_mode: BitmapFontColorMode::Auto,
        }
    }

    /// Overrides the family name reported by the compiled font.
    #[must_use]
    pub const fn with_family(mut self, family: &'a str) -> Self {
        self.family = Some(family);
        self
    }

    /// Selects the output color/mask encoding.
    #[must_use]
    pub const fn with_color_mode(mut self, color_mode: BitmapFontColorMode) -> Self {
        self.color_mode = color_mode;
        self
    }
}

struct CompiledGlyph {
    codepoint: Option<u32>,
    width: u8,
    height: u8,
    bearing_x: i8,
    bearing_y: i8,
    advance: u8,
    rgba: Vec<u8>,
}

struct BitmapFontSpec {
    family: String,
    ppem: u8,
    baseline: i16,
    line_height: u16,
    fixed_pitch: bool,
    color_mode: BitmapFontColorMode,
    /// Glyph 0 is `.notdef`, followed by sorted mapped glyphs.
    glyphs: Vec<CompiledGlyph>,
    /// Kerning pairs keyed by `(left_codepoint, right_codepoint) -> amount_px`.
    kernings: Vec<(u32, u32, i16)>,
}

/// Compiles a monospace grid spritesheet into a standalone OpenType bitmap SFNT byte buffer.
pub fn compile_grid_bitmap_font_sfnt(
    desc: &GridBitmapFontDesc<'_>,
) -> Result<Vec<u8>, BitmapFontError> {
    let family = desc.family.trim();
    if family.is_empty() {
        return Err(BitmapFontError::EmptyFamilyName);
    }
    desc.page.validate()?;
    let [tile_w, tile_h] = desc.tile_size;
    if tile_w == 0 || tile_h == 0 || tile_w > 255 || tile_h > 255 {
        return Err(BitmapFontError::InvalidDimensions);
    }
    let cols = desc.page.width / tile_w;
    let rows = desc.page.height / tile_h;
    if cols == 0 || rows == 0 {
        return Err(BitmapFontError::InvalidDimensions);
    }
    let max_cells = (cols as usize).saturating_mul(rows as usize);
    let line_height = if desc.line_height == 0 {
        tile_h
    } else {
        desc.line_height
    };
    let advance = if desc.advance == 0 {
        tile_w
    } else {
        desc.advance
    };
    let ppem = u8::try_from(line_height.max(tile_h))
        .ok()
        .filter(|&p| p > 0)
        .ok_or(BitmapFontError::InvalidDimensions)?;
    let advance_u8 = u8::try_from(advance).map_err(|_| BitmapFontError::InvalidDimensions)?;
    let baseline = i16::try_from(desc.baseline.min(line_height))
        .map_err(|_| BitmapFontError::InvalidDimensions)?;
    let bearing_y = i8::try_from(baseline.clamp(i16::from(i8::MIN), i16::from(i8::MAX)))
        .map_err(|_| BitmapFontError::InvalidDimensions)?;

    let mut by_codepoint = BTreeMap::<u32, CompiledGlyph>::new();
    for (index, ch) in desc.charset.chars().enumerate() {
        if index >= max_cells {
            break;
        }
        let cp = ch as u32;
        if by_codepoint.contains_key(&cp) {
            continue;
        }
        let cell_x = (index as u32 % cols) * tile_w;
        let cell_y = (index as u32 / cols) * tile_h;
        let mut rgba = Vec::with_capacity((tile_w as usize) * (tile_h as usize) * 4);
        let mut any_visible = false;
        for y in 0..tile_h {
            for x in 0..tile_w {
                let px = desc.page.pixel(cell_x + x, cell_y + y);
                if px[3] != 0 {
                    any_visible = true;
                }
                rgba.extend_from_slice(&px);
            }
        }
        let (width, height, glyph_rgba) = if any_visible {
            (tile_w as u8, tile_h as u8, rgba)
        } else {
            (0, 0, Vec::new())
        };
        by_codepoint.insert(
            cp,
            CompiledGlyph {
                codepoint: Some(cp),
                width,
                height,
                bearing_x: 0,
                bearing_y: if any_visible { bearing_y } else { 0 },
                advance: advance_u8,
                rgba: glyph_rgba,
            },
        );
    }

    if by_codepoint.is_empty() {
        return Err(BitmapFontError::EmptyCharset);
    }

    let mut glyphs = Vec::with_capacity(by_codepoint.len() + 1);
    glyphs.push(CompiledGlyph {
        codepoint: None,
        width: 0,
        height: 0,
        bearing_x: 0,
        bearing_y: 0,
        advance: advance_u8,
        rgba: Vec::new(),
    });
    glyphs.extend(by_codepoint.into_values());

    build_sfnt(&BitmapFontSpec {
        family: family.to_string(),
        ppem,
        baseline,
        line_height: u16::try_from(line_height).map_err(|_| BitmapFontError::InvalidDimensions)?,
        fixed_pitch: true,
        color_mode: desc.color_mode,
        glyphs,
        kernings: Vec::new(),
    })
}

/// Compiles an AngelCode BMFont text descriptor (`.fnt`) and its RGBA8 atlas pages into
/// a standalone OpenType bitmap SFNT byte buffer.
pub fn compile_bmfont_sfnt(desc: &BmFontDesc<'_>) -> Result<Vec<u8>, BitmapFontError> {
    if desc.pages.is_empty() {
        return Err(BitmapFontError::InvalidBmFont(
            "at least one atlas page is required".into(),
        ));
    }
    for page in desc.pages {
        page.validate()?;
    }

    let mut face_name: Option<String> = None;
    let mut info_size: Option<i32> = None;
    let mut line_height: Option<u32> = None;
    let mut base: Option<u32> = None;
    let mut parsed_chars = Vec::<BmChar>::new();
    let mut kernings = Vec::<(u32, u32, i16)>::new();

    for (line_no, raw_line) in desc.fnt_text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((tag, rest)) = split_bmfont_tag(line) else {
            continue;
        };
        let fields = parse_bmfont_fields(rest).map_err(|msg| {
            BitmapFontError::InvalidBmFont(format!("line {}: {msg}", line_no + 1))
        })?;
        match tag {
            "info" => {
                if let Some(face) = fields.get("face") {
                    face_name = Some(face.clone());
                }
                if let Some(size) = fields.get("size") {
                    info_size = Some(parse_i32(size, "info.size", line_no + 1)?);
                }
            }
            "common" => {
                if let Some(lh) = fields.get("lineHeight") {
                    line_height = Some(parse_u32(lh, "common.lineHeight", line_no + 1)?);
                }
                if let Some(b) = fields.get("base") {
                    base = Some(parse_u32(b, "common.base", line_no + 1)?);
                }
            }
            "char" => {
                let id = parse_u32(
                    req_field(&fields, "id", "char", line_no + 1)?,
                    "char.id",
                    line_no + 1,
                )?;
                let x = parse_u32(
                    req_field(&fields, "x", "char", line_no + 1)?,
                    "char.x",
                    line_no + 1,
                )?;
                let y = parse_u32(
                    req_field(&fields, "y", "char", line_no + 1)?,
                    "char.y",
                    line_no + 1,
                )?;
                let width = parse_u32(
                    req_field(&fields, "width", "char", line_no + 1)?,
                    "char.width",
                    line_no + 1,
                )?;
                let height = parse_u32(
                    req_field(&fields, "height", "char", line_no + 1)?,
                    "char.height",
                    line_no + 1,
                )?;
                let xoffset = fields
                    .get("xoffset")
                    .map(|v| parse_i32(v, "char.xoffset", line_no + 1))
                    .transpose()?
                    .unwrap_or(0);
                let yoffset = fields
                    .get("yoffset")
                    .map(|v| parse_i32(v, "char.yoffset", line_no + 1))
                    .transpose()?
                    .unwrap_or(0);
                let xadvance = parse_i32(
                    req_field(&fields, "xadvance", "char", line_no + 1)?,
                    "char.xadvance",
                    line_no + 1,
                )?;
                let page = fields
                    .get("page")
                    .map(|v| parse_u32(v, "char.page", line_no + 1))
                    .transpose()?
                    .unwrap_or(0);
                parsed_chars.push(BmChar {
                    id,
                    x,
                    y,
                    width,
                    height,
                    xoffset,
                    yoffset,
                    xadvance,
                    page,
                });
            }
            "kerning" => {
                let first = parse_u32(
                    req_field(&fields, "first", "kerning", line_no + 1)?,
                    "kerning.first",
                    line_no + 1,
                )?;
                let second = parse_u32(
                    req_field(&fields, "second", "kerning", line_no + 1)?,
                    "kerning.second",
                    line_no + 1,
                )?;
                let amount = parse_i32(
                    req_field(&fields, "amount", "kerning", line_no + 1)?,
                    "kerning.amount",
                    line_no + 1,
                )?;
                let amount =
                    i16::try_from(amount).map_err(|_| BitmapFontError::InvalidDimensions)?;
                if amount != 0 {
                    kernings.push((first, second, amount));
                }
            }
            _ => {}
        }
    }

    let family = desc
        .family
        .or(face_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(BitmapFontError::EmptyFamilyName)?
        .to_string();

    let line_height = line_height.ok_or_else(|| {
        BitmapFontError::InvalidBmFont("missing `common lineHeight=...` record".into())
    })?;
    if line_height == 0 {
        return Err(BitmapFontError::InvalidDimensions);
    }
    let baseline = base.unwrap_or(line_height);
    let raw_ppem = info_size
        .map(i32::unsigned_abs)
        .filter(|&s| s > 0)
        .unwrap_or(line_height);
    let ppem = u8::try_from(raw_ppem)
        .ok()
        .filter(|&p| p > 0)
        .ok_or(BitmapFontError::InvalidDimensions)?;

    let mut by_codepoint = BTreeMap::<u32, CompiledGlyph>::new();
    let mut distinct_advances = BTreeSet::<u8>::new();

    for ch in parsed_chars {
        if char::from_u32(ch.id).is_none() {
            continue;
        }
        let page = desc.pages.get(ch.page as usize).ok_or_else(|| {
            BitmapFontError::InvalidBmFont(format!("missing atlas page {}", ch.page))
        })?;
        let end_x =
            ch.x.checked_add(ch.width)
                .ok_or(BitmapFontError::InvalidDimensions)?;
        let end_y =
            ch.y.checked_add(ch.height)
                .ok_or(BitmapFontError::InvalidDimensions)?;
        if end_x > page.width || end_y > page.height || ch.width > 255 || ch.height > 255 {
            return Err(BitmapFontError::InvalidDimensions);
        }
        let advance =
            u8::try_from(ch.xadvance.max(0)).map_err(|_| BitmapFontError::InvalidDimensions)?;
        distinct_advances.insert(advance);

        let bearing_x = i8::try_from(ch.xoffset.clamp(i32::from(i8::MIN), i32::from(i8::MAX)))
            .map_err(|_| BitmapFontError::InvalidDimensions)?;
        let raw_bearing_y = (baseline as i32).saturating_sub(ch.yoffset);
        let bearing_y = i8::try_from(raw_bearing_y.clamp(i32::from(i8::MIN), i32::from(i8::MAX)))
            .map_err(|_| BitmapFontError::InvalidDimensions)?;

        let mut rgba = Vec::with_capacity((ch.width as usize) * (ch.height as usize) * 4);
        let mut any_visible = false;
        for row in 0..ch.height {
            for col in 0..ch.width {
                let px = page.pixel(ch.x + col, ch.y + row);
                if px[3] != 0 {
                    any_visible = true;
                }
                rgba.extend_from_slice(&px);
            }
        }
        let (width, height, glyph_rgba) = if any_visible && ch.width > 0 && ch.height > 0 {
            (ch.width as u8, ch.height as u8, rgba)
        } else {
            (0, 0, Vec::new())
        };
        by_codepoint.insert(
            ch.id,
            CompiledGlyph {
                codepoint: Some(ch.id),
                width,
                height,
                bearing_x: if width > 0 { bearing_x } else { 0 },
                bearing_y: if height > 0 { bearing_y } else { 0 },
                advance,
                rgba: glyph_rgba,
            },
        );
    }

    if by_codepoint.is_empty() {
        return Err(BitmapFontError::EmptyCharset);
    }

    let default_advance = by_codepoint
        .get(&(b' ' as u32))
        .or_else(|| by_codepoint.values().next())
        .map_or(ppem, |g| g.advance.max(1));

    let mut glyphs = Vec::with_capacity(by_codepoint.len() + 1);
    glyphs.push(CompiledGlyph {
        codepoint: None,
        width: 0,
        height: 0,
        bearing_x: 0,
        bearing_y: 0,
        advance: default_advance,
        rgba: Vec::new(),
    });
    glyphs.extend(by_codepoint.into_values());

    build_sfnt(&BitmapFontSpec {
        family,
        ppem,
        baseline: i16::try_from(baseline.min(line_height))
            .map_err(|_| BitmapFontError::InvalidDimensions)?,
        line_height: u16::try_from(line_height).map_err(|_| BitmapFontError::InvalidDimensions)?,
        fixed_pitch: distinct_advances.len() <= 1,
        color_mode: desc.color_mode,
        glyphs,
        kernings,
    })
}

struct BmChar {
    id: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    xoffset: i32,
    yoffset: i32,
    xadvance: i32,
    page: u32,
}

fn split_bmfont_tag(line: &str) -> Option<(&str, &str)> {
    let split = line.find(char::is_whitespace)?;
    Some((&line[..split], line[split..].trim()))
}

fn parse_bmfont_fields(mut input: &str) -> Result<BTreeMap<String, String>, String> {
    let mut fields = BTreeMap::new();
    while !input.is_empty() {
        input = input.trim_start();
        if input.is_empty() {
            break;
        }
        let eq = input
            .find('=')
            .ok_or_else(|| format!("expected `key=value` near `{input}`"))?;
        let key = input[..eq].trim();
        if key.is_empty() {
            return Err("empty key before `=`".into());
        }
        input = &input[eq + 1..];
        let value = if let Some(rest) = input.strip_prefix('"') {
            let close = rest
                .find('"')
                .ok_or_else(|| format!("unterminated quoted string for `{key}`"))?;
            let val = &rest[..close];
            input = &rest[close + 1..];
            val.to_string()
        } else {
            let end = input.find(char::is_whitespace).unwrap_or(input.len());
            let val = &input[..end];
            input = &input[end..];
            val.to_string()
        };
        fields.insert(key.to_string(), value);
    }
    Ok(fields)
}

fn req_field<'a>(
    fields: &'a BTreeMap<String, String>,
    key: &str,
    record: &str,
    line: usize,
) -> Result<&'a str, BitmapFontError> {
    fields.get(key).map(String::as_str).ok_or_else(|| {
        BitmapFontError::InvalidBmFont(format!("line {line}: `{record}` missing `{key}`"))
    })
}

fn parse_u32(val: &str, field: &str, line: usize) -> Result<u32, BitmapFontError> {
    val.parse::<u32>().map_err(|_| {
        BitmapFontError::InvalidBmFont(format!("line {line}: invalid {field} `{val}`"))
    })
}

fn parse_i32(val: &str, field: &str, line: usize) -> Result<i32, BitmapFontError> {
    val.parse::<i32>().map_err(|_| {
        BitmapFontError::InvalidBmFont(format!("line {line}: invalid {field} `{val}`"))
    })
}

fn detect_is_color(spec: &BitmapFontSpec) -> bool {
    match spec.color_mode {
        BitmapFontColorMode::AlphaMask => false,
        BitmapFontColorMode::ColorBgra => true,
        BitmapFontColorMode::Auto => spec.glyphs.iter().any(|g| {
            g.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|&[r, g_ch, b, a]| a != 0 && (r != 255 || g_ch != 255 || b != 255))
        }),
    }
}

fn build_sfnt(spec: &BitmapFontSpec) -> Result<Vec<u8>, BitmapFontError> {
    let num_glyphs =
        u16::try_from(spec.glyphs.len()).map_err(|_| BitmapFontError::TooManyGlyphs)?;
    if num_glyphs <= 1 || num_glyphs == u16::MAX {
        return Err(BitmapFontError::TooManyGlyphs);
    }

    let is_color = detect_is_color(spec);
    let ppem_u16 = u16::from(spec.ppem);
    // Exact integer font-units-per-pixel factor keeps shaped advances & kerning drift-free.
    let unit_scale = (1024 / ppem_u16.max(1)).max(1);
    let upem = ppem_u16.saturating_mul(unit_scale).max(ppem_u16);
    let fu_i16 = |px: i32| -> i16 {
        px.saturating_mul(i32::from(unit_scale))
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
    };
    let fu_u16 = |px: u32| -> u16 {
        px.saturating_mul(u32::from(unit_scale))
            .min(u32::from(u16::MAX)) as u16
    };

    let ascent_px = i32::from(spec.baseline);
    let descent_px = ascent_px - i32::from(spec.line_height);
    let ascent_fu = fu_i16(ascent_px);
    let descent_fu = fu_i16(descent_px);

    let mut codepoint_to_gid = BTreeMap::<u32, u16>::new();
    let mut max_advance_px = 0u32;
    let mut max_width_px = 0u8;
    let mut advance_sum = 0u64;
    let mut min_x = 0i32;
    let mut max_x = 0i32;
    let mut min_y = descent_px;
    let mut max_y = ascent_px;

    for (gid, g) in spec.glyphs.iter().enumerate() {
        if let Some(cp) = g.codepoint {
            codepoint_to_gid.insert(cp, gid as u16);
        }
        max_advance_px = max_advance_px.max(u32::from(g.advance));
        max_width_px = max_width_px.max(g.width);
        advance_sum += u64::from(g.advance);
        let gx0 = i32::from(g.bearing_x);
        let gx1 = gx0 + i32::from(g.width);
        let gy1 = i32::from(g.bearing_y);
        let gy0 = gy1 - i32::from(g.height);
        min_x = min_x.min(gx0);
        max_x = max_x.max(gx1);
        min_y = min_y.min(gy0);
        max_y = max_y.max(gy1);
    }

    let avg_advance_fu = fu_i16((advance_sum / spec.glyphs.len() as u64) as i32);

    let head = build_head(
        upem,
        fu_i16(min_x),
        fu_i16(min_y),
        fu_i16(max_x),
        fu_i16(max_y),
        ppem_u16,
    );
    let hhea = build_hhea(
        ascent_fu,
        descent_fu,
        fu_u16(max_advance_px),
        fu_i16(min_x),
        fu_i16(max_x),
        num_glyphs,
    );
    let maxp = build_maxp(num_glyphs);
    let os2 = build_os2(
        upem,
        avg_advance_fu,
        ascent_fu,
        descent_fu,
        &codepoint_to_gid,
    );
    let hmtx = build_hmtx(&spec.glyphs, unit_scale);
    let cmap = build_cmap(&codepoint_to_gid);
    let name = build_name(&spec.family);
    let post = build_post(spec.fixed_pitch, descent_fu, fu_i16(1).max(1));
    let (loc_table, data_table) = build_bitmap_tables(
        &spec.glyphs,
        spec.ppem,
        ascent_px,
        descent_px,
        max_width_px,
        is_color,
    );

    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"OS/2", os2),
        (*b"cmap", cmap),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"maxp", maxp),
        (*b"name", name),
        (*b"post", post),
    ];

    if is_color {
        tables.push((*b"CBDT", data_table));
        tables.push((*b"CBLC", loc_table));
    } else {
        tables.push((*b"EBDT", data_table));
        tables.push((*b"EBLC", loc_table));
    }

    if let Some(kern) = build_kern(&spec.kernings, &codepoint_to_gid, unit_scale) {
        tables.push((*b"kern", kern));
    }

    tables.sort_by_key(|(tag, _)| *tag);
    Ok(assemble_sfnt(tables))
}

fn build_head(
    upem: u16,
    x_min: i16,
    y_min: i16,
    x_max: i16,
    y_max: i16,
    lowest_rec_ppem: u16,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(54);
    push_u32(&mut b, 0x0001_0000); // majorVersion=1, minorVersion=0
    push_u32(&mut b, 0x0001_0000); // fontRevision=1.0
    push_u32(&mut b, 0); // checkSumAdjustment (patched after assembly)
    push_u32(&mut b, 0x5F0F_3CF5); // magicNumber
    push_u16(&mut b, 0x0003); // flags: baseline y=0, lsb x=0
    push_u16(&mut b, upem);
    b.extend_from_slice(&[0u8; 16]); // created, modified
    push_i16(&mut b, x_min);
    push_i16(&mut b, y_min);
    push_i16(&mut b, x_max);
    push_i16(&mut b, y_max);
    push_u16(&mut b, 0); // macStyle
    push_u16(&mut b, lowest_rec_ppem.max(1));
    push_i16(&mut b, 2); // fontDirectionHint
    push_i16(&mut b, 0); // indexToLocFormat
    push_i16(&mut b, 0); // glyphDataFormat
    debug_assert_eq!(b.len(), 54);
    b
}

fn build_hhea(
    ascender: i16,
    descender: i16,
    advance_width_max: u16,
    min_lsb: i16,
    x_max_extent: i16,
    num_hmetrics: u16,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(36);
    push_u32(&mut b, 0x0001_0000); // major=1, minor=0
    push_i16(&mut b, ascender);
    push_i16(&mut b, descender);
    push_i16(&mut b, 0); // lineGap
    push_u16(&mut b, advance_width_max);
    push_i16(&mut b, min_lsb);
    push_i16(&mut b, 0); // minRightSideBearing
    push_i16(&mut b, x_max_extent);
    push_i16(&mut b, 1); // caretSlopeRise
    push_i16(&mut b, 0); // caretSlopeRun
    push_i16(&mut b, 0); // caretOffset
    b.extend_from_slice(&[0u8; 8]); // reserved
    push_i16(&mut b, 0); // metricDataFormat
    push_u16(&mut b, num_hmetrics);
    debug_assert_eq!(b.len(), 36);
    b
}

fn build_maxp(num_glyphs: u16) -> Vec<u8> {
    // Version 0.5 (6 bytes) is valid for bitmap-only SFNT fonts with no glyf table.
    let mut b = Vec::with_capacity(6);
    push_u32(&mut b, 0x0000_5000);
    push_u16(&mut b, num_glyphs);
    b
}

fn build_os2(
    upem: u16,
    avg_char_width: i16,
    ascender: i16,
    descender: i16,
    cmap: &BTreeMap<u32, u16>,
) -> Vec<u8> {
    let first_char = cmap
        .keys()
        .next()
        .copied()
        .unwrap_or(0x20)
        .min(u32::from(u16::MAX)) as u16;
    let last_char = cmap
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0x20)
        .min(u32::from(u16::MAX)) as u16;
    let sub = (upem / 2).min(i16::MAX as u16) as i16;
    let strike_size = (upem / 16).max(1).min(i16::MAX as u16) as i16;
    let strike_pos =
        (i32::from(ascender) / 2).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    let win_ascent = ascender.max(0) as u16;
    let win_descent = (-i32::from(descender)).max(0).min(i32::from(u16::MAX)) as u16;
    let x_height = (i32::from(ascender) * 7 / 10)
        .max(1)
        .min(i32::from(i16::MAX)) as i16;
    let cap_height = ascender.max(1);

    let mut b = Vec::with_capacity(96);
    push_u16(&mut b, 4); // version 4
    push_i16(&mut b, avg_char_width);
    push_u16(&mut b, 400); // usWeightClass (Regular)
    push_u16(&mut b, 5); // usWidthClass (Medium)
    push_u16(&mut b, 0); // fsType
    push_i16(&mut b, sub); // ySubscriptXSize
    push_i16(&mut b, sub); // ySubscriptYSize
    push_i16(&mut b, 0); // ySubscriptXOffset
    push_i16(&mut b, sub / 4); // ySubscriptYOffset
    push_i16(&mut b, sub); // ySuperscriptXSize
    push_i16(&mut b, sub); // ySuperscriptYSize
    push_i16(&mut b, 0); // ySuperscriptXOffset
    push_i16(&mut b, sub / 2); // ySuperscriptYOffset
    push_i16(&mut b, strike_size); // yStrikeoutSize
    push_i16(&mut b, strike_pos); // yStrikeoutPosition
    push_i16(&mut b, 0); // sFamilyClass
    b.extend_from_slice(&[0u8; 10]); // panose
    push_u32(&mut b, 1); // ulUnicodeRange1 (Basic Latin)
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    b.extend_from_slice(b"FRET"); // achVendID
    push_u16(&mut b, 0x0040 | 0x0080); // fsSelection: REGULAR | USE_TYPO_METRICS
    push_u16(&mut b, first_char);
    push_u16(&mut b, last_char);
    push_i16(&mut b, ascender); // sTypoAscender
    push_i16(&mut b, descender); // sTypoDescender
    push_i16(&mut b, 0); // sTypoLineGap
    push_u16(&mut b, win_ascent);
    push_u16(&mut b, win_descent);
    push_u32(&mut b, 1); // ulCodePageRange1 (Latin 1)
    push_u32(&mut b, 0); // ulCodePageRange2
    push_i16(&mut b, x_height);
    push_i16(&mut b, cap_height);
    push_u16(&mut b, 0); // usDefaultChar
    push_u16(&mut b, 0x0020); // usBreakChar
    push_u16(&mut b, 0); // usMaxContext
    debug_assert_eq!(b.len(), 96);
    b
}

fn build_hmtx(glyphs: &[CompiledGlyph], unit_scale: u16) -> Vec<u8> {
    let mut b = Vec::with_capacity(glyphs.len() * 4);
    for g in glyphs {
        let adv = u16::from(g.advance).saturating_mul(unit_scale);
        let lsb = (i32::from(g.bearing_x) * i32::from(unit_scale))
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        push_u16(&mut b, adv);
        push_i16(&mut b, lsb);
    }
    b
}

fn build_cmap(map: &BTreeMap<u32, u16>) -> Vec<u8> {
    let format4 = build_cmap_format4(map);
    let has_non_bmp = map.keys().any(|&cp| cp > 0xFFFF);
    let format12 = has_non_bmp.then(|| build_cmap_format12(map));

    let num_tables: u16 = if format12.is_some() { 2 } else { 1 };
    let header_len = 4 + usize::from(num_tables) * 8;
    let mut b =
        Vec::with_capacity(header_len + format4.len() + format12.as_ref().map_or(0, Vec::len));
    push_u16(&mut b, 0); // version
    push_u16(&mut b, num_tables);

    // Record 0: Platform 3 (Windows), Encoding 1 (Unicode BMP) -> Format 4
    let f4_offset = header_len as u32;
    push_u16(&mut b, 3);
    push_u16(&mut b, 1);
    push_u32(&mut b, f4_offset);

    if let Some(ref f12) = format12 {
        // Record 1: Platform 3 (Windows), Encoding 10 (Unicode full repertoire) -> Format 12
        let f12_offset = f4_offset + format4.len() as u32;
        push_u16(&mut b, 3);
        push_u16(&mut b, 10);
        push_u32(&mut b, f12_offset);
        b.extend_from_slice(&format4);
        b.extend_from_slice(f12);
    } else {
        b.extend_from_slice(&format4);
    }
    b
}

fn build_cmap_format4(map: &BTreeMap<u32, u16>) -> Vec<u8> {
    // Group contiguous BMP runs where (gid - cp) is constant.
    let mut segments: Vec<(u16, u16, i16)> = Vec::new();
    for (&cp, &gid) in map {
        if cp >= 0xFFFF {
            break;
        }
        let cp16 = cp as u16;
        let delta = gid.wrapping_sub(cp16) as i16;
        if let Some(last) = segments.last_mut()
            && last.1.checked_add(1) == Some(cp16)
            && last.2 == delta
        {
            last.1 = cp16;
        } else {
            segments.push((cp16, cp16, delta));
        }
    }
    // Mandatory sentinel segment.
    segments.push((0xFFFF, 0xFFFF, 1));

    let seg_count = segments.len() as u16;
    let seg_count_x2 = seg_count * 2;
    let pow2 = seg_count.next_power_of_two() >> u16::from(!seg_count.is_power_of_two());
    let search_range = pow2 * 2;
    let entry_selector = pow2.trailing_zeros() as u16;
    let range_shift = seg_count_x2.saturating_sub(search_range);
    let length = 16 + usize::from(seg_count) * 8;

    let mut b = Vec::with_capacity(length);
    push_u16(&mut b, 4); // format
    push_u16(&mut b, length as u16);
    push_u16(&mut b, 0); // language
    push_u16(&mut b, seg_count_x2);
    push_u16(&mut b, search_range);
    push_u16(&mut b, entry_selector);
    push_u16(&mut b, range_shift);
    for &(_, end, _) in &segments {
        push_u16(&mut b, end);
    }
    push_u16(&mut b, 0); // reservedPad
    for &(start, _, _) in &segments {
        push_u16(&mut b, start);
    }
    for &(_, _, delta) in &segments {
        push_i16(&mut b, delta);
    }
    for _ in &segments {
        push_u16(&mut b, 0); // idRangeOffset = 0 (direct delta)
    }
    debug_assert_eq!(b.len(), length);
    b
}

fn build_cmap_format12(map: &BTreeMap<u32, u16>) -> Vec<u8> {
    let mut groups: Vec<(u32, u32, u32)> = Vec::new();
    for (&cp, &gid) in map {
        let gid32 = u32::from(gid);
        if let Some(last) = groups.last_mut()
            && last.1.checked_add(1) == Some(cp)
            && last.2 + (last.1 - last.0) + 1 == gid32
        {
            last.1 = cp;
        } else {
            groups.push((cp, cp, gid32));
        }
    }
    let length = 16 + groups.len() * 12;
    let mut b = Vec::with_capacity(length);
    push_u16(&mut b, 12); // format
    push_u16(&mut b, 0); // reserved
    push_u32(&mut b, length as u32);
    push_u32(&mut b, 0); // language
    push_u32(&mut b, groups.len() as u32);
    for (start, end, start_gid) in groups {
        push_u32(&mut b, start);
        push_u32(&mut b, end);
        push_u32(&mut b, start_gid);
    }
    debug_assert_eq!(b.len(), length);
    b
}

fn build_name(family: &str) -> Vec<u8> {
    let ps_name: String = family
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(63)
        .collect();
    let ps_name = if ps_name.is_empty() {
        "BitmapFont".to_string()
    } else {
        ps_name
    };

    let records: [(u16, &str); 6] = [
        (1, family),
        (2, "Regular"),
        (3, family),
        (4, family),
        (5, "Version 1.0"),
        (6, ps_name.as_str()),
    ];

    let mut string_storage = Vec::new();
    let mut encoded = Vec::with_capacity(records.len());
    for (name_id, text) in records {
        let offset = string_storage.len() as u16;
        for unit in text.encode_utf16() {
            push_u16(&mut string_storage, unit);
        }
        let len = (string_storage.len() as u16) - offset;
        encoded.push((name_id, len, offset));
    }

    let storage_offset = (6 + encoded.len() * 12) as u16;
    let mut b = Vec::with_capacity(usize::from(storage_offset) + string_storage.len());
    push_u16(&mut b, 0); // format
    push_u16(&mut b, encoded.len() as u16);
    push_u16(&mut b, storage_offset);
    for (name_id, len, offset) in encoded {
        push_u16(&mut b, 3); // platformID: Windows
        push_u16(&mut b, 1); // encodingID: Unicode BMP
        push_u16(&mut b, 0x0409); // languageID: en-US
        push_u16(&mut b, name_id);
        push_u16(&mut b, len);
        push_u16(&mut b, offset);
    }
    b.extend_from_slice(&string_storage);
    b
}

fn build_post(fixed_pitch: bool, underline_position: i16, underline_thickness: i16) -> Vec<u8> {
    let mut b = Vec::with_capacity(32);
    push_u32(&mut b, 0x0003_0000); // version 3.0 (no glyph names)
    push_u32(&mut b, 0); // italicAngle
    push_i16(&mut b, underline_position);
    push_i16(&mut b, underline_thickness);
    push_u32(&mut b, u32::from(fixed_pitch));
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    debug_assert_eq!(b.len(), 32);
    b
}

fn build_kern(
    kernings: &[(u32, u32, i16)],
    codepoint_to_gid: &BTreeMap<u32, u16>,
    unit_scale: u16,
) -> Option<Vec<u8>> {
    let mut pairs = BTreeMap::<(u16, u16), i16>::new();
    for &(first, second, amount_px) in kernings {
        let Some(&left) = codepoint_to_gid.get(&first) else {
            continue;
        };
        let Some(&right) = codepoint_to_gid.get(&second) else {
            continue;
        };
        let value = (i32::from(amount_px) * i32::from(unit_scale))
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        if value != 0 {
            pairs.insert((left, right), value);
        }
    }
    if pairs.is_empty() {
        return None;
    }
    let max_pairs = ((u16::MAX as usize) - 14) / 6;
    let count = pairs.len().min(max_pairs) as u16;
    let subtable_len = 14 + usize::from(count) * 6;
    let pow2 = count.next_power_of_two() >> u16::from(!count.is_power_of_two());
    let search_range = pow2 * 6;
    let entry_selector = pow2.trailing_zeros() as u16;
    let range_shift = count * 6 - search_range;

    let mut b = Vec::with_capacity(4 + subtable_len);
    push_u16(&mut b, 0); // version
    push_u16(&mut b, 1); // nTables
    // Subtable header (format 0)
    push_u16(&mut b, 0); // version
    push_u16(&mut b, subtable_len as u16);
    push_u16(&mut b, 0x0001); // coverage: horizontal, format 0
    push_u16(&mut b, count);
    push_u16(&mut b, search_range);
    push_u16(&mut b, entry_selector);
    push_u16(&mut b, range_shift);
    for ((left, right), value) in pairs.into_iter().take(usize::from(count)) {
        push_u16(&mut b, left);
        push_u16(&mut b, right);
        push_i16(&mut b, value);
    }
    Some(b)
}

fn build_bitmap_tables(
    glyphs: &[CompiledGlyph],
    ppem: u8,
    ascent_px: i32,
    descent_px: i32,
    max_width_px: u8,
    is_color: bool,
) -> (Vec<u8>, Vec<u8>) {
    let major: u16 = if is_color { 3 } else { 2 };
    let bit_depth: u8 = if is_color { 32 } else { 8 };

    // Build EBDT / CBDT data table (format 1: SmallGlyphMetrics + byte-aligned pixel bytes).
    let mut bdt = Vec::new();
    push_u16(&mut bdt, major);
    push_u16(&mut bdt, 0); // minorVersion
    let image_data_offset = bdt.len() as u32;

    let mut sbit_offsets = Vec::with_capacity(glyphs.len() + 1);
    for g in glyphs {
        let rel = (bdt.len() as u32) - image_data_offset;
        sbit_offsets.push(rel);
        // SmallGlyphMetrics (5 bytes)
        bdt.push(g.height);
        bdt.push(g.width);
        bdt.push(g.bearing_x as u8);
        bdt.push(g.bearing_y as u8);
        bdt.push(g.advance);
        if g.width > 0 && g.height > 0 {
            if is_color {
                for &[r, g_ch, b_ch, a] in g.rgba.as_chunks::<4>().0 {
                    let pm = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
                    bdt.extend_from_slice(&[pm(b_ch), pm(g_ch), pm(r), a]);
                }
            } else {
                for &[_, _, _, a] in g.rgba.as_chunks::<4>().0 {
                    bdt.push(a);
                }
            }
        }
    }
    sbit_offsets.push((bdt.len() as u32) - image_data_offset);

    // Build EBLC / CBLC location table (IndexSubTableFormat 1 -> 32-bit offsets, ImageFormat 1).
    let index_subtable_len = 8 + sbit_offsets.len() * 4;
    let index_tables_size = (8 + index_subtable_len) as u32;
    let index_subtable_array_offset: u32 = 8 + 48;
    let last_gid = (glyphs.len() - 1) as u16;
    let ascender_i8 = ascent_px.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8;
    let descender_i8 = descent_px.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8;

    let mut blc =
        Vec::with_capacity(index_subtable_array_offset as usize + index_tables_size as usize);
    // Header (8 bytes)
    push_u16(&mut blc, major);
    push_u16(&mut blc, 0); // minorVersion
    push_u32(&mut blc, 1); // numSizes
    // BitmapSize record (48 bytes)
    push_u32(&mut blc, index_subtable_array_offset);
    push_u32(&mut blc, index_tables_size);
    push_u32(&mut blc, 1); // numberOfIndexSubTables
    push_u32(&mut blc, 0); // colorRef
    // hori SbitLineMetrics (12 bytes)
    blc.extend_from_slice(&[
        ascender_i8 as u8,
        descender_i8 as u8,
        max_width_px,
        1, // caretSlopeNumerator
        0, // caretSlopeDenominator
        0, // caretOffset
        0, // minOriginSB
        0, // minAdvanceSB
        ascender_i8 as u8,
        descender_i8 as u8,
        0,
        0,
    ]);
    // vert SbitLineMetrics (12 bytes)
    blc.extend_from_slice(&[0u8; 12]);
    push_u16(&mut blc, 0); // startGlyphIndex
    push_u16(&mut blc, last_gid); // endGlyphIndex
    blc.push(ppem); // ppemX
    blc.push(ppem); // ppemY
    blc.push(bit_depth);
    blc.push(1); // flags: horizontal
    // IndexSubTableArray (8 bytes)
    push_u16(&mut blc, 0); // firstGlyphIndex
    push_u16(&mut blc, last_gid); // lastGlyphIndex
    push_u32(&mut blc, 8); // additionalOffsetToIndexSubtable
    // IndexSubTableFormat 1
    push_u16(&mut blc, 1); // indexFormat
    push_u16(&mut blc, 1); // imageFormat
    push_u32(&mut blc, image_data_offset);
    for off in sbit_offsets {
        push_u32(&mut blc, off);
    }

    (blc, bdt)
}

fn assemble_sfnt(tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    let num_tables = tables.len() as u16;
    let pow2 = num_tables.next_power_of_two() >> u16::from(!num_tables.is_power_of_two());
    let search_range = pow2 * 16;
    let entry_selector = pow2.trailing_zeros() as u16;
    let range_shift = num_tables * 16 - search_range;

    let dir_size = 12 + tables.len() * 16;
    let total_data: usize = tables.iter().map(|(_, data)| (data.len() + 3) & !3).sum();
    let mut sfnt = Vec::with_capacity(dir_size + total_data);

    push_u32(&mut sfnt, 0x0001_0000); // sfntVersion
    push_u16(&mut sfnt, num_tables);
    push_u16(&mut sfnt, search_range);
    push_u16(&mut sfnt, entry_selector);
    push_u16(&mut sfnt, range_shift);

    let mut offset = dir_size;
    let mut head_offset = None;
    for (tag, data) in &tables {
        if tag == b"head" {
            head_offset = Some(offset);
        }
        let checksum = sfnt_checksum(data);
        sfnt.extend_from_slice(tag);
        push_u32(&mut sfnt, checksum);
        push_u32(&mut sfnt, offset as u32);
        push_u32(&mut sfnt, data.len() as u32);
        offset += (data.len() + 3) & !3;
    }

    for (_, data) in tables {
        sfnt.extend_from_slice(&data);
        while !sfnt.len().is_multiple_of(4) {
            sfnt.push(0);
        }
    }

    if let Some(head_off) = head_offset {
        let whole = sfnt_checksum(&sfnt);
        let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(whole);
        sfnt[head_off + 8..head_off + 12].copy_from_slice(&adjustment.to_be_bytes());
    }
    sfnt
}

fn sfnt_checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    let (chunks, rem) = bytes.as_chunks::<4>();
    for &chunk in chunks {
        sum = sum.wrapping_add(u32::from_be_bytes(chunk));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn push_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

#[cfg(all(test, feature = "raster"))]
mod tests {
    use super::*;
    use crate::{
        FontScope, FontSource, GlyphKey,
        raster::{BakedGlyphRepresentation, BakedPixelEncoding, GlyphBakeRecipe, GlyphRasterizer},
    };
    use skrifa::{FontRef, MetadataProvider, raw::TableProvider};

    fn make_2x2_grid_atlas(color: [u8; 4]) -> Vec<u8> {
        // 2 tiles side-by-side, each 4x4 pixels -> 8x4 RGBA8 atlas.
        let mut rgba = vec![0u8; 8 * 4 * 4];
        let mut set = |x: usize, y: usize, px: [u8; 4]| {
            let i = (y * 8 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&px);
        };
        // Tile 0 ('A'): solid 2x2 center square at (1..3, 1..3)
        for y in 1..3 {
            for x in 1..3 {
                set(x, y, color);
            }
        }
        // Tile 1 ('B'): diagonal pixels at (4, 0) and (7, 3)
        set(4, 0, color);
        set(7, 3, color);
        rgba
    }

    #[test]
    fn grid_alpha_mask_compiles_valid_ebdt_sfnt_and_rasterizes_exact_pixels() {
        let rgba = make_2x2_grid_atlas([255, 255, 255, 255]);
        let desc = GridBitmapFontDesc::new(
            "RetroGrid",
            BitmapAtlasPage::new(8, 4, &rgba),
            [4, 4],
            "AB",
            4,
        );
        let sfnt = compile_grid_bitmap_font_sfnt(&desc).unwrap();
        let font = FontRef::new(&sfnt).unwrap();
        assert!(font.eblc().is_ok());
        assert!(font.ebdt().is_ok());
        assert!(font.cblc().is_err());

        let gid_a = font.charmap().map('A').unwrap().to_u32() as u16;
        let gid_b = font.charmap().map('B').unwrap().to_u32() as u16;
        assert_ne!(gid_a, 0);
        assert_ne!(gid_b, 0);

        let source = FontSource {
            data: &sfnt,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        };
        let mut raster = GlyphRasterizer::default();
        let baked = raster
            .bake_glyph(
                &source,
                gid_a,
                GlyphBakeRecipe::new(BakedGlyphRepresentation::Coverage, 4 * 16),
            )
            .unwrap()
            .unwrap();
        assert_eq!(baked.encoding, BakedPixelEncoding::CoverageR8);
        assert_eq!([baked.width, baked.height], [4, 4]);
        assert_eq!(
            baked.pixels,
            &[
                0, 0, 0, 0, //
                0, 255, 255, 0, //
                0, 255, 255, 0, //
                0, 0, 0, 0,
            ]
        );
        assert_eq!(
            GlyphRasterizer::nearest_bitmap_strike_ppem(source, gid_a, 16.0),
            Some(4.0)
        );
    }

    #[test]
    fn grid_color_bitmap_compiles_valid_cbdt_bgra_sfnt() {
        let rgba = make_2x2_grid_atlas([255, 192, 0, 255]);
        let desc = GridBitmapFontDesc::new(
            "GoldPixel",
            BitmapAtlasPage::new(8, 4, &rgba),
            [4, 4],
            "AB",
            4,
        );
        let sfnt = compile_grid_bitmap_font_sfnt(&desc).unwrap();
        let font = FontRef::new(&sfnt).unwrap();
        assert!(font.cblc().is_ok());
        assert!(font.cbdt().is_ok());
        assert!(font.eblc().is_err());

        let gid_a = font.charmap().map('A').unwrap().to_u32() as u16;
        let source = FontSource {
            data: &sfnt,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        };
        let mut raster = GlyphRasterizer::default();
        let baked = raster
            .bake_glyph(
                &source,
                gid_a,
                GlyphBakeRecipe::new(BakedGlyphRepresentation::Coverage, 4 * 16),
            )
            .unwrap()
            .unwrap();
        assert_eq!(baked.encoding, BakedPixelEncoding::ColorRgba8);
        assert_eq!([baked.width, baked.height], [4, 4]);
        // Center pixel (1,1) keeps non-zero golden RGB and full alpha.
        let center = &baked.pixels[(4 + 1) * 4..(4 + 2) * 4];
        assert_eq!(center[3], 255);
        assert!(center[0] > center[1] && center[1] > center[2] && center[2] == 0);
    }

    #[test]
    fn bmfont_parses_info_common_chars_and_kerning() {
        let rgba = make_2x2_grid_atlas([255, 255, 255, 255]);
        let fnt = r#"
info face="PixelRPG" size=8 bold=0 italic=0
common lineHeight=8 base=6 scaleW=8 scaleH=4 pages=1
page id=0 file="atlas.png"
chars count=3
char id=32 x=0 y=0 width=0 height=0 xoffset=0 yoffset=0 xadvance=4 page=0 chnl=15
char id=65 x=0 y=0 width=4 height=4 xoffset=1 yoffset=2 xadvance=6 page=0 chnl=15
char id=66 x=4 y=0 width=4 height=4 xoffset=0 yoffset=2 xadvance=5 page=0 chnl=15
kernings count=1
kerning first=65 second=66 amount=-1
"#;
        let page = BitmapAtlasPage::new(8, 4, &rgba);
        let sfnt = compile_bmfont_sfnt(&BmFontDesc::new(fnt, &[page])).unwrap();
        let font = FontRef::new(&sfnt).unwrap();
        assert!(font.kern().is_ok());
        let gid_a = font.charmap().map('A').unwrap().to_u32() as u16;
        let gid_space = font.charmap().map(' ').unwrap().to_u32() as u16;
        assert_ne!(gid_a, 0);
        assert_ne!(gid_space, 0);

        let source = FontSource {
            data: &sfnt,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        };
        let mut raster = GlyphRasterizer::default();
        // Empty space glyph yields Ok(None), visible 'A' yields exact 4x4 mask.
        assert!(
            raster
                .bake_glyph(
                    &source,
                    gid_space,
                    GlyphBakeRecipe::new(BakedGlyphRepresentation::Coverage, 8 * 16),
                )
                .unwrap()
                .is_none()
        );
        let baked = raster
            .bake_glyph(
                &source,
                gid_a,
                GlyphBakeRecipe::new(BakedGlyphRepresentation::Coverage, 8 * 16),
            )
            .unwrap()
            .unwrap();
        assert_eq!([baked.width, baked.height], [4, 4]);
        assert_eq!([baked.left, baked.top], [1.0, 4.0]); // bearing_x = 1, bearing_y = base(6) - yoffset(2) = 4

        // Nearest-neighbor bitmap resize keeps binary 0/255 edges with zero Mitchell ringing.
        let scaled = raster
            .bake_glyph(
                &source,
                gid_a,
                GlyphBakeRecipe::new(BakedGlyphRepresentation::Coverage, 16 * 16)
                    .with_nearest_bitmap(true),
            )
            .unwrap()
            .unwrap();
        assert_eq!([scaled.width, scaled.height], [8, 8]);
        assert!(
            scaled.pixels.iter().all(|&v| v == 0 || v == 255),
            "nearest bitmap resize must not introduce Mitchell grey fringes: {:?}",
            scaled.pixels
        );

        let _ = (
            FontScope::new(1, 0),
            GlyphKey {
                font_id: 0,
                glyph_id: gid_a,
                size_px_q4: 128,
            },
        );
    }
}
