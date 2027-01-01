use fret_loader::{
    AbiContract, BundleRole, DOMAIN_CONTENT, EXPECTED_SECTION_VERSION, FRETB_HEADER_LEN,
    FRETB_MAGIC, SECTION_ENTRY_LEN, SUPPORTED_ABI_FEATURES, SectionKind,
};

/// Computes a deterministic test digest over the header prefix and payload.
pub fn fake_digest_parts(domain: &[u8; 16], prefix: &[u8], body: &[u8]) -> [u8; 16] {
    let mut acc = [0u8; 16];
    for (i, &b) in domain.iter().chain(prefix).chain(body).enumerate() {
        if let Some(slot) = acc.get_mut(i & 15) {
            *slot = slot.wrapping_add(b.wrapping_mul((i as u8).wrapping_add(1)));
        }
    }
    acc
}

/// Builds an aligned test image with a synthetic digest.
pub fn build_fretb(
    role: BundleRole,
    flags: u8,
    binding_hash: [u8; 16],
    sections: &[(SectionKind, u32, &[u8])],
    sig_tail: Option<[u8; 64]>,
) -> Vec<u8> {
    let dir_end = FRETB_HEADER_LEN + sections.len() * SECTION_ENTRY_LEN;
    let mut directory = vec![0u8; sections.len() * SECTION_ENTRY_LEN];
    let mut body = Vec::new();

    let mut cursor = dir_end;
    for (entry, &(kind, elem_cnt, payload)) in directory
        .as_chunks_mut::<SECTION_ENTRY_LEN>()
        .0
        .iter_mut()
        .zip(sections)
    {
        let aligned = cursor.next_multiple_of(16);
        body.resize(aligned - dir_end, 0);
        let sec_off = aligned as u32;
        let sec_len = payload.len() as u32;
        body.extend_from_slice(payload);
        cursor = aligned + payload.len();

        put(entry, 0, &(kind as u16).to_le_bytes());
        put(entry, 2, &EXPECTED_SECTION_VERSION.to_le_bytes());
        put(entry, 4, &elem_cnt.to_le_bytes());
        put(entry, 8, &sec_off.to_le_bytes());
        put(entry, 12, &sec_len.to_le_bytes());
    }
    let total_byte_len = cursor.next_multiple_of(16);
    body.resize(total_byte_len - dir_end, 0);

    directory.extend(body);
    let mut file = Vec::with_capacity(total_byte_len);
    file.extend(FRETB_MAGIC);
    file.extend([role as u8, flags]);
    file.extend((sections.len() as u16).to_le_bytes());
    file.extend((total_byte_len as u32).to_le_bytes());
    file.extend(binding_hash);
    file.extend([0xAB; 16]);
    file.extend(AbiContract::with_features(SUPPORTED_ABI_FEATURES).to_le_bytes());
    file.extend(fake_digest_parts(DOMAIN_CONTENT, &file, &directory));
    file.extend(directory);
    if let Some(sig) = sig_tail {
        file.extend_from_slice(&sig);
    }
    file
}

/// Writes a field into a binary fixture, checking its entire extent before mutation.
#[track_caller]
pub fn put(bytes: &mut [u8], offset: usize, value: &[u8]) {
    let destination = bytes.iter_mut().skip(offset).take(value.len());
    assert_eq!(destination.len(), value.len(), "fixture field at {offset}");
    for (slot, byte) in destination.zip(value) {
        *slot = *byte;
    }
}
