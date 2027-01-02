//! Logical lengths for registered MIME formats in padded global memory.
use std::num::NonZeroUsize;

use super::{ReadError, RgbaImage};

const BITMAPV5HEADER_SIZE: usize = 124;
const BI_BITFIELDS: u32 = 3;
const LCS_SRGB: u32 = 0x7352_4742;
const LCS_GM_IMAGES: u32 = 4;

/// Encodes top-down straight-alpha RGBA8 pixels into a `CF_DIBV5` payload
/// (`BITMAPV5HEADER` followed by bottom-up BGRA32 scanlines).
pub fn encode_dibv5(image: RgbaImage<'_>) -> Result<Vec<u8>, ReadError> {
    let width = image.width;
    let height = image.height;
    if width == 0 || height == 0 || width > i32::MAX as u32 / 4 || height > i32::MAX as u32 {
        return Err(ReadError::PayloadTooLarge);
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(ReadError::PayloadTooLarge)?;
    let pixel_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or(ReadError::PayloadTooLarge)?;
    let size_image = u32::try_from(pixel_bytes).map_err(|_| ReadError::PayloadTooLarge)?;
    let total_bytes = BITMAPV5HEADER_SIZE
        .checked_add(pixel_bytes)
        .filter(|&n| n <= isize::MAX as usize)
        .ok_or(ReadError::PayloadTooLarge)?;
    if image.rgba.len() != pixel_bytes {
        return Err(ReadError::Native(
            "clipboard image buffer length does not match dimensions".into(),
        ));
    }

    let mut out = Vec::new();
    out.try_reserve_exact(total_bytes)
        .map_err(|_| ReadError::PayloadTooLarge)?;
    out.extend_from_slice(&(BITMAPV5HEADER_SIZE as u32).to_le_bytes()); // bV5Size
    out.extend_from_slice(&(width as i32).to_le_bytes()); // bV5Width
    out.extend_from_slice(&(height as i32).to_le_bytes()); // bV5Height (positive = bottom-up)
    out.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    out.extend_from_slice(&BI_BITFIELDS.to_le_bytes()); // bV5Compression
    out.extend_from_slice(&size_image.to_le_bytes()); // bV5SizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5XPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5YPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrImportant
    out.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
    out.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
    out.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
    out.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
    out.extend_from_slice(&LCS_SRGB.to_le_bytes()); // bV5CSType
    out.extend_from_slice(&[0u8; 36]); // bV5Endpoints (CIEXYZTRIPLE)
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaRed
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaGreen
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaBlue
    out.extend_from_slice(&LCS_GM_IMAGES.to_le_bytes()); // bV5Intent
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileData
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileSize
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5Reserved
    debug_assert_eq!(out.len(), BITMAPV5HEADER_SIZE);

    // Emit bottom-up BGRA32 rows for maximum Win32 app compatibility (Paint, Word, Slack, arboard).
    for row in image.rgba.chunks_exact(row_bytes).rev() {
        for px in row.chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    Ok(out)
}

const MIME_LABEL_MAX: usize = 127;
// One custom label and optional PNG plus their lengths fit in 512 padded bytes.
const LENGTH_RECORD_MAX: usize = (size_of::<u64>() + 2 * MIME_LABEL_MAX + 1).next_power_of_two();
pub(super) const PAYLOAD_PADDING_MAX: usize = 4096;

pub(super) fn registration_name(name: &str) -> std::borrow::Cow<'_, str> {
    if name.len() == 52 {
        std::borrow::Cow::Owned(format!("{name}\0"))
    } else {
        std::borrow::Cow::Borrowed(name)
    }
}

pub(super) fn length_record(mime: &str, len: usize) -> Result<Vec<u8>, ReadError> {
    if mime.is_empty() || mime.bytes().any(|b| b == 0) {
        return Err(ReadError::Unsupported);
    }
    let name_len = u8::try_from(mime.len()).map_err(|_| ReadError::PayloadTooLarge)?;
    // Each representation carries a byte-counted MIME label and logical size.
    let mut record = Vec::with_capacity(1 + size_of::<u64>() + mime.len());
    record.push(name_len);
    record.extend_from_slice(&(len as u64).to_le_bytes());
    record.extend_from_slice(mime.as_bytes());
    Ok(record)
}

pub(super) fn build_length_records(
    formats: &[(&str, &[u8])],
    standard: bool,
) -> Result<Vec<u8>, ReadError> {
    if formats.is_empty() {
        return Err(ReadError::ContentUnavailable);
    }
    let mut lengths = Vec::new();
    let mut seen = Vec::with_capacity(formats.len());
    for &(mime, bytes) in formats {
        if mime.is_empty() || mime.bytes().any(|b| b == 0) {
            return Err(ReadError::Unsupported);
        }
        if seen
            .iter()
            .any(|prev: &&str| prev.eq_ignore_ascii_case(mime))
        {
            return Err(ReadError::Unsupported);
        }
        seen.push(mime);
        match mime {
            "text/plain" | "text/html" if standard => {
                std::str::from_utf8(bytes).map_err(|error| ReadError::Native(error.to_string()))?;
            }
            _ => {
                lengths.extend(length_record(mime, bytes.len())?);
                if lengths.len() > LENGTH_RECORD_MAX {
                    return Err(ReadError::PayloadTooLarge);
                }
            }
        }
    }
    Ok(lengths)
}

pub(super) fn read_padding_record(
    mime: &str,
    size: Option<NonZeroUsize>,
    read: impl FnOnce(&mut [u8]) -> Result<usize, ReadError>,
) -> Result<Option<usize>, ReadError> {
    let Some(size) = size.filter(|size| size.get() <= LENGTH_RECORD_MAX) else {
        return Ok(None);
    };
    let mut record = [0; LENGTH_RECORD_MAX];
    let record = &mut record[..size.get()];
    if read(record)? != record.len() {
        return Ok(None);
    }
    Ok(logical_size(mime, record))
}

fn logical_size(mime: &str, record: &[u8]) -> Option<usize> {
    let mut rest = record;
    let mut found = None;
    while let Some((&size, bytes)) = rest.split_first() {
        if size == 0 {
            return bytes.iter().all(|&b| b == 0).then_some(found).flatten();
        }
        let (len, labels) = bytes.split_first_chunk::<8>()?;
        let (name, tail) = labels.split_at_checked(size as usize)?;
        if name.eq_ignore_ascii_case(mime.as_bytes()) {
            if found.is_some() {
                return None;
            }
            found = Some(usize::try_from(u64::from_le_bytes(*len)).ok()?);
        }
        rest = tail;
    }
    found
}

pub(super) fn read_payload(
    native_size: usize,
    logical_size: Option<usize>,
    limit: usize,
    read: impl FnOnce(&mut [u8]) -> Result<usize, ReadError>,
) -> Result<Vec<u8>, ReadError> {
    let logical_size = logical_size.filter(|&len| {
        native_size
            .checked_sub(len)
            .is_some_and(|padding| padding <= PAYLOAD_PADDING_MAX)
    });
    if native_size > limit && logical_size.is_none_or(|len| len > limit) {
        return Err(ReadError::PayloadTooLarge);
    }
    let mut bytes = vec![0; native_size];
    if read(&mut bytes)? != native_size {
        return Err(ReadError::ContentUnavailable);
    }
    if let Some(len) = logical_size
        && bytes[len..].iter().all(|&byte| byte == 0)
    {
        bytes.truncate(len);
    }
    if bytes.len() > limit {
        return Err(ReadError::PayloadTooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_secondary_png_uses_its_own_exact_length() {
        let mut record = length_record("application/x-color", 2).unwrap();
        record.extend(length_record("image/png", 3).unwrap());
        record.extend([0; 8]);
        assert_eq!(
            windows_read("application/x-color", &record, &[3, 0, 0, 0], 2).unwrap(),
            [3, 0]
        );
        assert_eq!(
            windows_read("image/png", &record, &[1, 2, 0, 0], 3).unwrap(),
            [1, 2, 0]
        );
        assert!(windows_read("image/png", &record, &[1, 2, 0, 1], 3).is_err());
    }

    #[test]
    fn windows_length_preserves_binary_zeroes_and_ignores_unrelated_records() {
        let name = "application/vnd.fret";
        let mut record = length_record(name, 2).unwrap();
        record.extend([0; 3]);
        let padded = [42, 0, 0, 0];
        let read = |mime, record: &[u8]| windows_read(mime, record, &padded, usize::MAX).unwrap();
        assert_eq!(read("application/vnd.fret.other", &record), padded);
        assert_eq!(read(name, &length_record(name, 10).unwrap()), padded);
        assert_eq!(read(name, &length_record(name, 0).unwrap()), padded);
        assert_eq!(read(name, &record), [42, 0]);
        assert!(
            windows_read(name, &length_record(name, 0).unwrap(), &[0], usize::MAX)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn windows_registration_preserves_the_native_name_at_the_small_buffer_boundary() {
        let name = format!("application/{}", "x".repeat(40));
        let registered = registration_name(&name);
        assert_eq!(registered.strip_suffix('\0'), Some(name.as_str()));
        assert!(matches!(
            registration_name("application/octet-stream"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn windows_length_record_accepts_padding_after_the_maximum_mime_name() {
        let name = format!(
            "{}/{}",
            "a".repeat(MIME_LABEL_MAX),
            "b".repeat(MIME_LABEL_MAX)
        );
        assert_eq!(name.len(), u8::MAX as usize);
        let mut record = length_record(&name, 2).unwrap();
        record.resize(record.len().next_multiple_of(16), 0);
        let payload = [0x0f, 0, 0, 0];
        assert_eq!(
            windows_read(&name, &record, &payload, usize::MAX).unwrap(),
            [0x0f, 0]
        );
    }

    #[test]
    fn windows_length_record_is_bounded_before_copying_native_bytes() {
        use std::num::NonZeroUsize;

        let mime = "application/octet-stream";
        let payload = [42, 0, 0, 0];
        for size in [NonZeroUsize::new(513), NonZeroUsize::new(1 << 20), None] {
            let logical_size = read_padding_record(mime, size, |_| {
                panic!("invalid clipboard length metadata must not be read");
            })
            .unwrap();
            let read = read_payload(payload.len(), logical_size, usize::MAX, |out| {
                out.copy_from_slice(&payload);
                Ok(out.len())
            })
            .unwrap();
            assert_eq!(read, payload);
        }
        let mut record = length_record(mime, 2).unwrap();
        record.resize(512, 0);
        assert_eq!(
            windows_read(mime, &record, &payload, usize::MAX).unwrap(),
            [42, 0]
        );
    }

    fn windows_read(
        mime: &str,
        record: &[u8],
        payload: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, ReadError> {
        let logical_size =
            read_padding_record(mime, std::num::NonZeroUsize::new(record.len()), |out| {
                out.copy_from_slice(record);
                Ok(out.len())
            })?;
        read_payload(payload.len(), logical_size, limit, |out| {
            out.copy_from_slice(payload);
            Ok(out.len())
        })
    }

    #[test]
    fn windows_mime_checks_limits_after_validating_bounded_zero_padding() {
        let mime = "application/octet-stream";
        let empty = length_record(mime, 0).unwrap();
        assert!(windows_read(mime, &empty, &[0; 16], 0).unwrap().is_empty());

        let record = length_record(mime, 2).unwrap();
        let padded = [42, 0, 0, 0];
        assert_eq!(windows_read(mime, &record, &padded, 2).unwrap(), [42, 0]);
        for attempt in [
            windows_read(mime, &record, &padded, 1),
            windows_read(mime, &record, &[42, 0, 7, 0], 2),
            windows_read("application/other", &record, &padded, 2),
        ] {
            assert!(matches!(attempt, Err(ReadError::PayloadTooLarge)));
        }
        assert!(matches!(
            read_payload(PAYLOAD_PADDING_MAX + 1, Some(0), 0, |_| {
                panic!("unbounded padding must not be copied");
            }),
            Err(ReadError::PayloadTooLarge)
        ));
    }

    #[test]
    fn windows_publish_validation_rejects_empty_oversized_duplicate_and_invalid_utf8_before_mutating()
     {
        assert_eq!(
            build_length_records(&[], true),
            Err(ReadError::ContentUnavailable)
        );
        assert_eq!(
            build_length_records(&[("", b"x")], false),
            Err(ReadError::Unsupported)
        );
        assert_eq!(
            build_length_records(&[("application/x\0bad", b"x")], false),
            Err(ReadError::Unsupported)
        );
        assert_eq!(
            build_length_records(
                &[
                    ("application/vnd.test", b"a"),
                    ("APPLICATION/VND.TEST", b"b"),
                ],
                true
            ),
            Err(ReadError::Unsupported)
        );
        let over_255 = format!("application/{}", "x".repeat(250));
        assert_eq!(
            build_length_records(&[(over_255.as_str(), b"x")], false),
            Err(ReadError::PayloadTooLarge)
        );
        let max_a = format!(
            "{}/{}",
            "a".repeat(MIME_LABEL_MAX),
            "b".repeat(MIME_LABEL_MAX)
        );
        let max_b = format!(
            "{}/{}",
            "c".repeat(MIME_LABEL_MAX),
            "d".repeat(MIME_LABEL_MAX)
        );
        assert_eq!(
            build_length_records(&[(max_a.as_str(), b"1"), (max_b.as_str(), b"2")], true),
            Err(ReadError::PayloadTooLarge)
        );
        assert!(matches!(
            build_length_records(&[("text/plain", &[0xff])], true),
            Err(ReadError::Native(_))
        ));
    }

    #[test]
    fn dibv5_encoder_writes_valid_header_and_bottom_up_bgra_pixels() {
        #[cfg(target_os = "windows")]
        assert_eq!(
            BITMAPV5HEADER_SIZE,
            std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPV5HEADER>()
        );
        // 2x2 RGBA: top row = [red, green], bottom row = [blue, semi-white]
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 200, // row 0 (top)
            0, 0, 255, 128, 10, 20, 30, 40, // row 1 (bottom)
        ];
        let bytes = encode_dibv5(RgbaImage {
            width: 2,
            height: 2,
            rgba: &rgba,
        })
        .unwrap();
        assert_eq!(bytes.len(), BITMAPV5HEADER_SIZE + rgba.len());
        let u32_at = |offset: usize| {
            u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
        };
        let u16_at = |offset: usize| {
            u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
        };
        assert_eq!(u32_at(0), 124); // bV5Size
        assert_eq!(u32_at(4) as i32, 2); // bV5Width
        assert_eq!(u32_at(8) as i32, 2); // bV5Height (bottom-up)
        assert_eq!(u16_at(12), 1); // bV5Planes
        assert_eq!(u16_at(14), 32); // bV5BitCount
        assert_eq!(u32_at(16), BI_BITFIELDS); // bV5Compression
        assert_eq!(u32_at(20), 16); // bV5SizeImage
        assert_eq!(u32_at(40), 0x00FF_0000); // bV5RedMask
        assert_eq!(u32_at(44), 0x0000_FF00); // bV5GreenMask
        assert_eq!(u32_at(48), 0x0000_00FF); // bV5BlueMask
        assert_eq!(u32_at(52), 0xFF00_0000); // bV5AlphaMask
        assert_eq!(u32_at(56), LCS_SRGB); // bV5CSType
        assert_eq!(u32_at(108), LCS_GM_IMAGES); // bV5Intent

        let pixels = &bytes[BITMAPV5HEADER_SIZE..];
        // Bottom row first, BGRA byte order.
        assert_eq!(
            pixels,
            &[
                255, 0, 0, 128, 30, 20, 10, 40, // original row 1 in BGRA
                0, 0, 255, 255, 0, 255, 0, 200, // original row 0 in BGRA
            ]
        );
    }

    #[test]
    fn dibv5_encoder_rejects_zero_overflowing_and_mismatched_buffers() {
        assert_eq!(
            encode_dibv5(RgbaImage {
                width: 0,
                height: 1,
                rgba: &[]
            }),
            Err(ReadError::PayloadTooLarge)
        );
        assert_eq!(
            encode_dibv5(RgbaImage {
                width: 1,
                height: 0,
                rgba: &[]
            }),
            Err(ReadError::PayloadTooLarge)
        );
        assert_eq!(
            encode_dibv5(RgbaImage {
                width: u32::MAX,
                height: 2,
                rgba: &[]
            }),
            Err(ReadError::PayloadTooLarge)
        );
        assert_eq!(
            encode_dibv5(RgbaImage {
                width: 65_536,
                height: 65_536,
                rgba: &[]
            }),
            Err(ReadError::PayloadTooLarge)
        );
        assert!(matches!(
            encode_dibv5(RgbaImage {
                width: 2,
                height: 2,
                rgba: &[0; 12]
            }),
            Err(ReadError::Native(_))
        ));
    }
}
