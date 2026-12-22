//! Bitmap-only face containing the same glyphs used for the outline comparison.

use font_test_data::bebuffer::BeBuffer;
use fret_render::{
    FontScope, FontSource, PositionedGlyph,
    raster::{GlyphRasterizer, GlyphVariant, RasterContent, RasterImage},
};

pub(super) fn bitmap_face(
    scope: FontScope,
    font: FontSource<'_>,
    glyphs: &[PositionedGlyph],
    ppem: u8,
) -> Vec<u8> {
    let mut rasterizer = GlyphRasterizer::default();
    let mut image = RasterImage::new();
    let mut offsets = vec![0];
    let mut ebdt = BeBuffer::new().push(0x0002_0000_u32);
    for glyph in glyphs {
        assert_eq!(glyph.key.size_px_q4, u16::from(ppem) * 16);
        let variant = GlyphVariant {
            glyph: glyph.key,
            stroke_q4: 0,
            subpixel_x: 0,
            hint_mode: false,
        };
        let bitmap = rasterizer
            .scale(scope, font, variant, 512)
            .unwrap()
            .render_into(&mut image)
            .unwrap();
        assert!(bitmap.outline);
        assert_eq!(image.content, RasterContent::Mask);
        let placement = image.placement;
        let width = u8::try_from(placement.width).unwrap();
        let height = u8::try_from(placement.height).unwrap();
        let left = i8::try_from(placement.left).unwrap();
        let top = i8::try_from(placement.top).unwrap();
        // EBDT image format 1 uses small glyph metrics followed by byte-aligned rows.
        ebdt = ebdt
            .extend([height, width])
            .extend([left, top])
            .push(width)
            .extend(image.data.iter().copied());
        offsets.push(ebdt.len() as u32 - 4);
    }

    let last_glyph = u16::try_from(glyphs.len()).unwrap();
    let index_size = 16 + 4 * offsets.len() as u32;
    let eblc = BeBuffer::new()
        // One 48-byte bitmap size table following the 8-byte header.
        .extend([0x0002_0000_u32, 1, 56, index_size, 1, 0])
        .extend([0_u8; 24]) // Horizontal and vertical line metrics.
        .extend([1_u16, last_glyph])
        .extend([ppem, ppem, 8, 1]) // ppem X/Y, bit depth, horizontal flag.
        // One index subtable at offset 8 from the start of the index records.
        .extend([1_u16, last_glyph])
        .push(8_u32)
        .extend([1_u16, 1]) // Index format 1 and EBDT image format 1.
        .push(4_u32) // Offset of the first image, after the EBDT version.
        .extend(offsets);
    let maxp = BeBuffer::new().push(0x5000_u32).push(last_glyph + 1);
    let tables = [
        (b"EBDT", ebdt.as_slice()),
        (b"EBLC", eblc.as_slice()),
        (b"maxp", maxp.as_slice()),
    ];
    let mut directory = BeBuffer::new()
        .push(0x0001_0000_u32)
        .extend([3_u16, 32, 1, 16]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in tables {
        directory = directory
            .extend(*tag)
            .extend([0_u32, offset as u32, data.len() as u32]);
        offset += data.len().next_multiple_of(4);
    }
    let mut face = directory.as_slice().to_vec();
    for (_, data) in tables {
        face.extend_from_slice(data);
        face.resize(face.len().next_multiple_of(4), 0);
    }
    face
}
