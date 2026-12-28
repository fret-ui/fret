use fret_loader::{
    BundleRole, DOMAIN_CONTENT, EXPECTED_SECTION_VERSION, FRETB_ABI_FINGERPRINT_OFFSET,
    FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN, FRETB_MAGIC, SECTION_ENTRY_LEN, SectionKind, align16,
    current_abi_fingerprint,
};

pub fn fake_digest_parts(domain: &[u8; 16], prefix: &[u8], body: &[u8]) -> [u8; 16] {
    let mut acc = [0u8; 16];
    for (i, &b) in domain.iter().chain(prefix).chain(body).enumerate() {
        acc[i & 15] = acc[i & 15].wrapping_add(b.wrapping_mul((i as u8).wrapping_add(1)));
    }
    acc
}

pub fn build_fretb(
    role: BundleRole,
    flags: u8,
    binding_hash: [u8; 16],
    sections: &[(SectionKind, u32, &[u8])],
    sig_tail: Option<[u8; 64]>,
) -> Vec<u8> {
    let dir_end = FRETB_HEADER_LEN + sections.len() * SECTION_ENTRY_LEN;
    let mut body = vec![0u8; sections.len() * SECTION_ENTRY_LEN];

    let mut cursor = dir_end;
    for (i, &(kind, elem_cnt, payload)) in sections.iter().enumerate() {
        let aligned = align16(cursor).unwrap();
        body.resize(aligned - FRETB_HEADER_LEN, 0);
        let sec_off = aligned as u32;
        let sec_len = payload.len() as u32;
        body.extend_from_slice(payload);
        cursor = aligned + payload.len();

        let ent = i * SECTION_ENTRY_LEN;
        body[ent..ent + 2].copy_from_slice(&(kind as u16).to_le_bytes());
        body[ent + 2..ent + 4].copy_from_slice(&EXPECTED_SECTION_VERSION.to_le_bytes());
        body[ent + 4..ent + 8].copy_from_slice(&elem_cnt.to_le_bytes());
        body[ent + 8..ent + 12].copy_from_slice(&sec_off.to_le_bytes());
        body[ent + 12..ent + 16].copy_from_slice(&sec_len.to_le_bytes());
    }
    let total_byte_len = align16(cursor).unwrap();
    body.resize(total_byte_len - FRETB_HEADER_LEN, 0);

    let mut file = vec![0u8; FRETB_HEADER_LEN];
    file[0..8].copy_from_slice(&FRETB_MAGIC);
    file[8] = role as u8;
    file[9] = flags;
    file[10..12].copy_from_slice(&(sections.len() as u16).to_le_bytes());
    file[12..16].copy_from_slice(&(total_byte_len as u32).to_le_bytes());
    file[16..32].copy_from_slice(&binding_hash);
    file[32..FRETB_ABI_FINGERPRINT_OFFSET].copy_from_slice(&[0xAB; 16]);
    file[FRETB_ABI_FINGERPRINT_OFFSET..FRETB_DIGEST_OFFSET]
        .copy_from_slice(&current_abi_fingerprint());
    let digest = fake_digest_parts(DOMAIN_CONTENT, &file[..FRETB_DIGEST_OFFSET], &body);
    file[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
    file.extend_from_slice(&body);
    if let Some(sig) = sig_tail {
        file.extend_from_slice(&sig);
    }
    file
}
