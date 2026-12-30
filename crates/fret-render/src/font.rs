use std::marker::PhantomData;

pub(crate) const EMBOLDEN_STRENGTH_EM: f32 = 1.0 / 32.0;
pub(crate) const EMBOLDEN_MITER_LIMIT: f32 = 6.0;

/// Borrowed face and instance data used to rasterize a draw list's glyphs.
#[derive(Debug, Clone, Copy)]
pub struct FontSource<'a> {
    /// Bytes of the font file or font collection.
    pub data: &'a [u8],
    /// Zero-based face index within `data`.
    pub index: u32,
    /// Variation coordinates in font axis order, normalized as signed 2.14 fixed point.
    pub normalized_coords: &'a [i16],
    /// Whether to apply synthetic bold when rasterizing the face.
    pub embolden: bool,
    /// Optional synthetic skew angle in degrees.
    pub skew_degrees: Option<f32>,
}

impl FontSource<'_> {
    /// Maximum per-axis synthetic bold displacement in ems, before skew or hinting.
    pub fn embolden_outset_em(self) -> f32 {
        if self.embolden {
            (EMBOLDEN_MITER_LIMIT + 1.0) * EMBOLDEN_STRENGTH_EM
        } else {
            0.0
        }
    }
}

/// First 128 bits of a domain-separated SHA-256 digest of a complete font instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontInstanceKey([u8; 16]);

impl FontInstanceKey {
    /// Hashes the source once, independently of document and local font IDs.
    pub fn from_font_source(source: &FontSource<'_>) -> Self {
        Self::from_parts(
            source.data,
            source.index,
            source.normalized_coords,
            source.embolden,
            source.skew_degrees,
        )
    }

    /// Encodes variable fields with u64 counts and fixed-width scalars in little endian.
    /// The skew presence byte distinguishes an absent angle from an explicit zero.
    pub fn from_parts(
        bytes: &[u8],
        face_index: u32,
        normalized_axes: &[i16],
        synthetic_bold: bool,
        skew_degrees: Option<f32>,
    ) -> Self {
        let mut hash = crate::quad_shader::Sha256::new();
        hash.update(b"fret:font-instance:v1\0");
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
        hash.update(&face_index.to_le_bytes());
        hash.update(&(normalized_axes.len() as u64).to_le_bytes());
        for axis in normalized_axes {
            hash.update(&axis.to_le_bytes());
        }
        hash.update(&[synthetic_bold.into(), skew_degrees.is_some().into()]);
        if let Some(angle) = skew_degrees {
            let canonical = if angle == 0.0 {
                0.0
            } else if angle.is_nan() {
                f32::NAN
            } else {
                angle
            };
            hash.update(&canonical.to_le_bytes());
        }
        let mut key = [0; 16];
        key.copy_from_slice(&hash.finish()[..16]);
        Self(key)
    }

    /// Stable bytes for cooked cache manifests.
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// Resolves local font IDs from the same font database that produced the draw list.
pub trait FontResolver {
    /// Returns the face and instance for `id`, or `None` if the ID cannot be resolved.
    fn resolve_font(&self, id: u32) -> Option<FontSource<'_>>;

    /// Returns a precomputed instance identity when available, without reading font bytes.
    fn resolve_font_key(&self, id: u32) -> Option<FontInstanceKey> {
        let _ = id;
        None
    }
}

/// Creates a resolver for manually authored draw lists from a face lookup.
pub fn font_resolver<'a, F>(lookup: F) -> impl FontResolver
where
    F: Fn(u32) -> Option<FontSource<'a>>,
{
    struct Lookup<'a, F>(F, PhantomData<&'a [u8]>);

    impl<'a, F: Fn(u32) -> Option<FontSource<'a>>> FontResolver for Lookup<'a, F> {
        fn resolve_font(&self, id: u32) -> Option<FontSource<'_>> {
            (self.0)(id)
        }
    }

    Lookup(lookup, PhantomData)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skew_keys_normalize_zero_and_nan_but_preserve_presence() {
        let key = |angle| FontInstanceKey::from_parts(b"face", 0, &[], false, angle);
        assert_eq!(key(Some(-0.0)), key(Some(0.0)));
        assert_ne!(key(None), key(Some(0.0)));
        assert_eq!(key(Some(f32::from_bits(0xffc0_0012))), key(Some(f32::NAN)));
    }

    #[test]
    fn instance_identity_is_stable_and_covers_every_input() {
        assert_eq!(size_of::<FontInstanceKey>(), 16);
        let source = FontSource {
            data: &[0; 128],
            index: 1,
            normalized_coords: &[-300, 128],
            embolden: true,
            skew_degrees: Some(12.0),
        };
        let key = FontInstanceKey::from_font_source(&source);
        assert_eq!(
            key.as_bytes(),
            &[
                84, 146, 88, 104, 140, 46, 235, 98, 145, 196, 41, 165, 196, 116, 1, 115
            ]
        );
        let copy = source.data.to_vec();
        assert_eq!(
            key,
            FontInstanceKey::from_parts(&copy, 1, &[-300, 128], true, Some(12.0))
        );
        for other in [
            FontSource {
                data: &[1; 128],
                ..source
            },
            FontSource { index: 2, ..source },
            FontSource {
                normalized_coords: &[128, -300],
                ..source
            },
            FontSource {
                embolden: false,
                ..source
            },
            FontSource {
                skew_degrees: None,
                ..source
            },
            FontSource {
                skew_degrees: Some(11.0),
                ..source
            },
        ] {
            assert_ne!(key, FontInstanceKey::from_font_source(&other));
        }
        assert_eq!(font_resolver(|_| Some(source)).resolve_font_key(1), None);
    }
}
