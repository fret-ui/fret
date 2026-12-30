use std::borrow::Cow;

use fret_render::{TtcError, extract_ttc_face};

const MAX_TTC_FUZZ_BYTES: usize = 1024 * 1024;
const SFNT_CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;

fn read_be_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn sfnt_checksum(aligned: &[u8]) -> u32 {
    let (chunks, _) = aligned.as_chunks::<4>();
    chunks
        .iter()
        .fold(0u32, |acc, &w| acc.wrapping_add(u32::from_be_bytes(w)))
}

/// Fuzz harness for [`fret_render::extract_ttc_face`].
///
/// Uses a 2-byte little-endian selector (`0xffff -> u32::MAX`, otherwise `0..=65534`, covering the
/// full `0..=1024` TTC face index domain) and passes the remaining slice to `extract_ttc_face`.
/// Whenever `Ok(face)` is returned, independently verifies the amplification bound, SFNT header
/// search parameters, sorted tags, per-table checksums, 4-byte zero padding, `head.checkSumAdjustment`,
/// `skrifa::FontRef::new`, and zero-copy idempotency.
pub fn ttc_extract(input: &[u8]) -> Option<Result<usize, TtcError>> {
    let (prefix, tail) = input.split_at_checked(2)?;
    if tail.len() > MAX_TTC_FUZZ_BYTES {
        return None;
    }
    let selector = u16::from_le_bytes([prefix[0], prefix[1]]);
    let face_index = match selector {
        0xffff => u32::MAX,
        other => u32::from(other),
    };
    Some(ttc_extract_direct(tail, face_index))
}

/// Runs [`fret_render::extract_ttc_face`] with an explicit `face_index` and checks all post-conditions.
pub fn ttc_extract_direct(tail: &[u8], face_index: u32) -> Result<usize, TtcError> {
    let face = extract_ttc_face(tail, face_index)?;

    // Amplification invariant: output never exceeds clamp(2 * input, 64 KiB, 128 MiB).
    let amp_limit = tail
        .len()
        .saturating_mul(2)
        .clamp(64 * 1024, 128 * 1024 * 1024);
    assert!(
        face.len() <= amp_limit,
        "TTC output {} exceeded amplification cap {amp_limit} for input len {}",
        face.len(),
        tail.len(),
    );

    // Every accepted face (both standalone Borrowed and sliced Owned) must parse in skrifa directly.
    assert!(
        skrifa::FontRef::new(&face).is_ok(),
        "every accepted SFNT face must parse with skrifa::FontRef::new",
    );

    match &face {
        Cow::Borrowed(borrowed) => {
            assert_eq!(face_index, 0, "standalone fast path only allows face 0");
            assert!(
                std::ptr::eq(borrowed.as_ptr(), tail.as_ptr()) && borrowed.len() == tail.len(),
                "standalone fast path must borrow input slice identically",
            );
            assert!(matches!(
                &borrowed[..4],
                [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true"
            ));
        }
        Cow::Owned(owned) => {
            assert_eq!(owned.len() % 4, 0, "sliced SFNT must be 4-byte aligned");
            assert!(matches!(
                &owned[..4],
                [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true"
            ));
            let num_tables = read_be_u16(owned, 4).expect("valid SFNT header");
            assert!((1..=256).contains(&num_tables));

            let entry_selector = num_tables.ilog2() as u16;
            let search_range = (1u16 << entry_selector) * 16;
            let range_shift = num_tables * 16 - search_range;
            assert_eq!(read_be_u16(owned, 6), Some(search_range));
            assert_eq!(read_be_u16(owned, 8), Some(entry_selector));
            assert_eq!(read_be_u16(owned, 10), Some(range_shift));

            // Independently verify every table record: ascending tags, 4-byte alignment, zero
            // padding bytes, exact big-endian u32 checksum (with head[8..12] zeroed), and
            // mandatory `head` table with whole-font checksum == 0xB1B0AFBA.
            let mut prev_tag: Option<[u8; 4]> = None;
            let mut has_head = false;
            for i in 0..usize::from(num_tables) {
                let off = 12 + i * 16;
                let tag: [u8; 4] = owned[off..off + 4].try_into().unwrap();
                if let Some(prev) = prev_tag {
                    assert!(prev < tag, "sliced SFNT tags must be strictly sorted");
                }
                prev_tag = Some(tag);
                let stored_checksum = read_be_u32(owned, off + 4).unwrap();
                let tbl_off = read_be_u32(owned, off + 8).unwrap() as usize;
                let tbl_len = read_be_u32(owned, off + 12).unwrap() as usize;
                assert_eq!(tbl_off % 4, 0);
                let padded_len = (tbl_len + 3) & !3;
                assert!(tbl_off + padded_len <= owned.len());
                // Every trailing alignment padding byte must be zero.
                assert!(
                    owned[tbl_off + tbl_len..tbl_off + padded_len]
                        .iter()
                        .all(|&b| b == 0),
                    "trailing table alignment padding for {tag:?} must be zero",
                );
                let mut table_copy = owned[tbl_off..tbl_off + padded_len].to_vec();
                if tag == *b"head" {
                    assert!(tbl_len >= 54);
                    has_head = true;
                    table_copy[8..12].fill(0);
                }
                assert_eq!(
                    sfnt_checksum(&table_copy),
                    stored_checksum,
                    "independent table checksum mismatch for {tag:?}",
                );
            }
            assert!(has_head, "sliced SFNT must carry a valid head table");
            assert_eq!(
                sfnt_checksum(owned),
                SFNT_CHECKSUM_MAGIC,
                "head.checkSumAdjustment must make whole-font checksum 0xB1B0AFBA",
            );

            // Idempotency: re-extracting face 0 from the sliced standalone SFNT is zero-copy.
            let round_trip = extract_ttc_face(owned, 0).expect("sliced SFNT re-extracts");
            assert!(matches!(round_trip, Cow::Borrowed(_)));
            assert!(std::ptr::eq(round_trip.as_ref().as_ptr(), owned.as_ptr()));
            assert_eq!(round_trip.len(), owned.len());
        }
    }

    Ok(face.len())
}
