use crate::admission::MountProfile;
use crate::error::{LoadError, SafeBytes};

/// Eight-byte magic identifying an ABI v1 bundle.
pub const FRETB_MAGIC: [u8; 8] = *b"FRETB\x00\x01\x00";
/// Eight-byte magic identifying a flat package archive.
pub const FRETPAK_MAGIC: [u8; 8] = *b"FRETPAK\0";
/// Domain separator for the bundle content digest.
pub const DOMAIN_CONTENT: &[u8; 16] = b"fretb-v1-content";
/// Prefix of the signed bundle header message.
pub const DOMAIN_ED25519: &[u8; 16] = b"fretb-v1-ed25519";
/// Domain separator for host ABI hashing.
pub const DOMAIN_HOSTABI: &[u8; 16] = b"fretb-v1-hostabi";
/// Domain separator for the archive directory digest.
pub const DOMAIN_FRETPAK: &[u8; 16] = b"fretpak-v1-dir\0\0";
/// Major distribution format understood by this reader.
pub const SUPPORTED_ABI_MAJOR: u16 = 1;
/// Latest compatible reader revision within the supported major.
pub const SUPPORTED_ABI_MINOR: u16 = 0;
/// Required interpretation of otherwise structurally compatible records.
pub const SUPPORTED_SEMANTIC_EPOCH: u32 = 0;
/// Requires extended-range colors.
pub const ABI_FEAT_HDR_COLOR: u64 = 1 << 0;
/// Requires the controller wire section.
pub const ABI_FEAT_CONTROLLER_WIRE_TABLE: u64 = 1 << 1;
/// Requires the state scope section.
pub const ABI_FEAT_STATE_SCOPE_TABLE: u64 = 1 << 2;
/// Requires the theme patch section.
pub const ABI_FEAT_THEME_PATCH_TABLE: u64 = 1 << 3;
/// Requires nominal controller protocols.
pub const ABI_FEAT_CUSTOM_WIRE_PROTOCOLS: u64 = 1 << 4;
/// Requires independent layout grants.
pub const ABI_FEAT_SPLIT_LAYOUT_CAPS: u64 = 1 << 5;
/// Requires bounded lookup instructions.
pub const ABI_FEAT_BOUNDED_LOOKUP_OP: u64 = 1 << 6;
/// Requires slot presence instructions.
pub const ABI_FEAT_HAS_SLOT_OP: u64 = 1 << 7;
/// Absolute line boxes in text styles, metric columns or dynamic bindings.
pub const ABI_FEAT_ABSOLUTE_LINE_HEIGHT: u64 = 1 << 8;
/// Fill records may carry a reactive presence guard.
pub const ABI_FEAT_GUARDED_FILL: u64 = 1 << 9;
/// Slot argument records may require a nominal controller role.
pub const ABI_FEAT_WIRED_SLOT: u64 = 1 << 10;
/// Requires lexical sibling pseudo-state bindings within a component instance.
pub const ABI_FEAT_SIBLING_WATCH: u64 = 1 << 11;
/// Union of all distribution features understood by this reader.
pub const SUPPORTED_ABI_FEATURES: u64 = ABI_FEAT_HDR_COLOR
    | ABI_FEAT_CONTROLLER_WIRE_TABLE
    | ABI_FEAT_STATE_SCOPE_TABLE
    | ABI_FEAT_THEME_PATCH_TABLE
    | ABI_FEAT_CUSTOM_WIRE_PROTOCOLS
    | ABI_FEAT_SPLIT_LAYOUT_CAPS
    | ABI_FEAT_BOUNDED_LOOKUP_OP
    | ABI_FEAT_HAS_SLOT_OP
    | ABI_FEAT_ABSOLUTE_LINE_HEIGHT
    | ABI_FEAT_GUARDED_FILL
    | ABI_FEAT_WIRED_SLOT
    | ABI_FEAT_SIBLING_WATCH;

/// Portable reader requirements encoded in bytes 48 through 63 of the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AbiContract {
    /// Required major format version.
    pub abi_major: u16,
    /// Earliest minor reader version that can load the bundle.
    pub min_reader_minor: u16,
    /// Features that the reader must implement.
    pub required_features: u64,
    /// Exact semantic revision required by the emitter.
    pub semantic_epoch: u32,
}

impl AbiContract {
    /// Returns the base contract without optional features.
    pub const fn baseline() -> Self {
        Self::with_features(0)
    }

    /// Constructs the current distribution contract with the supplied requirements.
    pub const fn with_features(required_features: u64) -> Self {
        Self {
            abi_major: SUPPORTED_ABI_MAJOR,
            min_reader_minor: SUPPORTED_ABI_MINOR,
            required_features,
            semantic_epoch: SUPPORTED_SEMANTIC_EPOCH,
        }
    }

    /// Encodes the packed 16-byte distribution contract.
    pub const fn to_le_bytes(self) -> [u8; 16] {
        let [a, b] = self.abi_major.to_le_bytes();
        let [c, d] = self.min_reader_minor.to_le_bytes();
        let [e, f, g, h, i, j, k, l] = self.required_features.to_le_bytes();
        let [m, n, o, p] = self.semantic_epoch.to_le_bytes();
        [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p]
    }

    /// Decodes a contract without checking reader compatibility.
    pub const fn from_le_bytes(bytes: [u8; 16]) -> Self {
        let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = bytes;
        Self {
            abi_major: u16::from_le_bytes([a, b]),
            min_reader_minor: u16::from_le_bytes([c, d]),
            required_features: u64::from_le_bytes([e, f, g, h, i, j, k, l]),
            semantic_epoch: u32::from_le_bytes([m, n, o, p]),
        }
    }

    fn supported_by(self, reader_minor: u16) -> bool {
        self.abi_major == SUPPORTED_ABI_MAJOR
            && self.min_reader_minor <= reader_minor
            && self.required_features & !SUPPORTED_ABI_FEATURES == 0
            && self.semantic_epoch == SUPPORTED_SEMANTIC_EPOCH
    }
}

/// Byte offset of the ABI contract in the bundle header.
pub const FRETB_ABI_CONTRACT_OFFSET: usize = 48;
/// Byte offset of the content digest in the bundle header.
pub const FRETB_DIGEST_OFFSET: usize = FRETB_ABI_CONTRACT_OFFSET + 16;
/// Fixed bundle header size in bytes.
pub const FRETB_HEADER_LEN: usize = FRETB_DIGEST_OFFSET + 16;
/// Signed message size in bytes, including the domain prefix.
pub const FRETB_ED25519_MSG_LEN: usize = DOMAIN_ED25519.len() + FRETB_HEADER_LEN;
/// Fixed archive header size in bytes.
pub const FRETPAK_HEADER_LEN: usize = 48;
/// Byte stride of archive directory entries.
pub const FRETPAK_ENTRY_LEN: usize = 32;
/// Maximum directory rows admitted per archive.
pub const MAX_FRETPAK_ENTRIES: usize = 4096;
/// Byte stride of bundle section descriptors.
pub const SECTION_ENTRY_LEN: usize = 16;
/// Encoded size of the static admission record in bytes.
pub const STATIC_ADMISSION_LEN: usize = 48;
/// Maximum section directory rows per bundle.
pub const MAX_SECTIONS: usize = 32;
/// Section format revision accepted by this verifier.
pub const EXPECTED_SECTION_VERSION: u16 = 1;
/// Header bit indicating a signature trailer.
pub const FRETB_FLAG_SIGNATURE: u8 = 1;
/// Header bit declaring extended-range color use.
pub const FRETB_FLAG_HDR: u8 = 1 << 1;
/// Ed25519 signature size in bytes, excluding the key.
pub const FRETB_SIGNATURE_LEN: usize = 64;
/// Bits carrying a calculation pool index.
pub const CALC_POOL_INDEX_MASK: u32 = 0x07FF_FFFF;
/// Header flag (`bytes[8..12]`) in `0x03 AssetAndFontTable` indicating that each font record
/// stores a `face_indices: [u32; file_count]` table immediately after `file_ids`.
pub const ASSET_TABLE_FLAG_FACE_INDICES: u32 = 1 << 0;
/// Maximum number of faces permitted inside a `.ttc`/`.otc` OpenType Font Collection.
pub const MAX_TTC_FONTS: u32 = 1024;

/// Rounds a byte offset up to a 16-byte boundary, returning `None` on overflow.
#[inline]
pub fn align16(v: usize) -> Option<usize> {
    v.checked_add(15).map(|x| x & !15)
}

/// Aligns a 64-bit archive offset up to 16 bytes with overflow checking.
#[inline]
pub fn align16_u64(v: u64) -> Option<u64> {
    v.checked_add(15).map(|x| x & !15)
}

/// Bundle privilege class governing permitted and required sections.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BundleRole {
    /// Application with host bindings and templates.
    App = 1,
    /// Restricted presentation overrides targeting an application.
    Mod = 2,
}

macro_rules! section_kinds {
    ($($name:ident = $id:literal,)+) => {
        /// Wire identifiers for sections in a bundle directory.
        #[repr(u16)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum SectionKind {
            $(
                #[doc = concat!("Section `", stringify!($id), "` in the bundle directory.")]
                $name = $id,
            )+
        }

        impl SectionKind {
            pub(crate) const ALL: &[Self] = &[$(Self::$name,)+];

            /// Decodes a section ID, rejecting unknown values.
            #[inline]
            pub const fn from_u16(raw: u16) -> Option<Self> {
                match raw {
                    $($id => Some(Self::$name),)+
                    _ => None,
                }
            }
        }
    };
}

section_kinds! {
    StaticAdmission = 0x01,
    StringAndSymPool = 0x02,
    AssetAndFontTable = 0x03,
    TypeAndSchemaTable = 0x04,
    SizingAndCalcPool = 0x05,
    RawTokenTables = 0x06,
    InkAndGradient = 0x07,
    TextMetricsPool = 0x08,
    SkinAndKeyframe = 0x09,
    HostBusBindings = 0x0A,
    TemplateRom = 0x0B,
    I18nCatalog = 0x0C,
    FlatExprDag = 0x0D,
    ModOverrides = 0x0E,
    ControllerWireTable = 0x0F,
    StateScopeTable = 0x10,
    ThemePatchTable = 0x11,
}

impl SectionKind {
    /// Returns the section’s bit in a presence or permission mask.
    #[inline]
    pub const fn bit(self) -> u64 {
        1u64 << (self as u16)
    }
}

pub(crate) const REQUIRED_APP_SECTIONS: u64 = SectionKind::StaticAdmission.bit()
    | SectionKind::StringAndSymPool.bit()
    | SectionKind::HostBusBindings.bit()
    | SectionKind::TemplateRom.bit();

pub(crate) const REQUIRED_MOD_SECTIONS: u64 = SectionKind::StaticAdmission.bit()
    | SectionKind::StringAndSymPool.bit()
    | SectionKind::ModOverrides.bit();

/// Decoded ABI v1 bundle metadata and verification status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FretbHeader {
    /// Privilege class used to check section access.
    pub role: BundleRole,
    /// Whether the verifier actually validated the signature.
    pub signature_verified: bool,
    /// Whether the header declares HDR colors.
    pub uses_hdr_color: bool,
    /// Number of populated directory entries.
    pub section_count: u16,
    /// Declared bundle size in bytes.
    pub total_byte_len: u32,
    /// Host schema or target package identity digest, depending on role.
    pub binding_hash: [u8; 16],
    /// Digest identifying the presentation snapshot for reload.
    pub presentation_hash: [u8; 16],
    /// Portable reader requirements.
    pub abi_contract: AbiContract,
    /// Truncated BLAKE3 digest of bundle content.
    pub content_blake3_128: [u8; 16],
}

/// Location and interpretation of a section within a bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionEntry {
    /// Identifies the payload format.
    pub kind: SectionKind,
    /// Wire revision of this section.
    pub version: u16,
    /// Logical element count declared for the section.
    pub elem_count: u32,
    /// Start in bytes relative to the bundle.
    pub byte_offset: u32,
    /// Payload size in bytes.
    pub byte_len: u32,
}

impl SectionEntry {
    /// Extracts this section's byte slice from the verified `.fretb` buffer.
    #[inline]
    pub fn slice<'a>(&self, raw_file: &'a [u8]) -> Option<&'a [u8]> {
        SafeBytes(raw_file).slice(self.byte_offset as usize, self.byte_len as usize)
    }
}

/// Verifies a flat 48 B-header `.fretpak` container and returns the byte `(offset, len)` of entry 0 (`.fretb`).
pub fn verify_fretpak_envelope(
    raw_pak: &[u8],
    max_mod_pak_bytes: u64,
    digest_dir_blake3_128: impl Fn(&[u8; 16], &[u8], &[u8]) -> [u8; 16],
    digest_payload_blake3_128: impl Fn(&[u8]) -> [u8; 16],
) -> Result<(usize, usize), LoadError> {
    if raw_pak.len() < FRETPAK_HEADER_LEN || (raw_pak.len() as u64) > max_mod_pak_bytes {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let r = SafeBytes(raw_pak);
    if r.slice(0, 8) != Some(&FRETPAK_MAGIC)
        || r.u16_le(8) != Some(1)
        || r.u16_le(10) != Some(0)
        || r.u64_le(24) != Some(0)
    {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let entry_count = r.u32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)? as usize;
    let total_byte_len = r.u64_le(16).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let dir_digest = r.bytes16(32).ok_or(LoadError::InvalidHeaderOrDigest)?;

    if entry_count == 0
        || entry_count > MAX_FRETPAK_ENTRIES
        || (total_byte_len % 16) != 0
        || total_byte_len != (raw_pak.len() as u64)
    {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let dir_bytes_len = entry_count
        .checked_mul(FRETPAK_ENTRY_LEN)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let header_prefix = r.slice(0, 32).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let dir_bytes = r
        .slice(FRETPAK_HEADER_LEN, dir_bytes_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if digest_dir_blake3_128(DOMAIN_FRETPAK, header_prefix, dir_bytes) != dir_digest {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let mut prev_end = (FRETPAK_HEADER_LEN as u64)
        .checked_add(dir_bytes_len as u64)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let mut prev_asset_key: Option<(u8, [u8; 16])> = None;
    let mut bundle_span = (0usize, 0usize);
    let mut entry0_digest = [0u8; 16];

    for i in 0..entry_count {
        let off = FRETPAK_HEADER_LEN + i * FRETPAK_ENTRY_LEN;
        let digest = r.bytes16(off).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let byte_off = r.u64_le(off + 16).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let byte_len = r.u32_le(off + 24).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let kind = r.u8_at(off + 28).ok_or(LoadError::InvalidHeaderOrDigest)?;
        if byte_len == 0 || !r.is_all_zero(off + 29, off + 32) {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if i == 0 {
            if kind != 0 {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            bundle_span = (
                usize::try_from(byte_off).map_err(|_| LoadError::InvalidHeaderOrDigest)?,
                byte_len as usize,
            );
            entry0_digest = digest;
        } else {
            if !(1..=5).contains(&kind) {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            let key = (kind, digest);
            if let Some(prev) = prev_asset_key
                && key <= prev
            {
                return Err(LoadError::InvalidHeaderOrDigest);
            }
            prev_asset_key = Some(key);
        }
        let expected_off = align16_u64(prev_end).ok_or(LoadError::InvalidHeaderOrDigest)?;
        if byte_off != expected_off {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let pad_start = usize::try_from(prev_end).map_err(|_| LoadError::InvalidHeaderOrDigest)?;
        let pad_end =
            usize::try_from(expected_off).map_err(|_| LoadError::InvalidHeaderOrDigest)?;
        if !r.is_all_zero(pad_start, pad_end) {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        prev_end = byte_off
            .checked_add(byte_len as u64)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        if prev_end > total_byte_len {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
    }

    let expected_total = align16_u64(prev_end).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let tail_start = usize::try_from(prev_end).map_err(|_| LoadError::InvalidHeaderOrDigest)?;
    if expected_total != total_byte_len || !r.is_all_zero(tail_start, raw_pak.len()) {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let bundle_bytes = r
        .slice(bundle_span.0, bundle_span.1)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if digest_payload_blake3_128(bundle_bytes) != entry0_digest {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    Ok(bundle_span)
}

/// Verifies the `.fretb` header, content digest, signature policy, zero-gap section
/// directory, and the structural records and motion tracks in the ROM sections.
pub fn verify_fretb_envelope(
    raw_file: &[u8],
    expected_binding_hash: Option<[u8; 16]>,
    profile: &MountProfile,
    digest_blake3_128: impl Fn(&[u8; 16], &[u8], &[u8]) -> [u8; 16],
    verify_ed25519: impl Fn(&[u8; FRETB_ED25519_MSG_LEN], &[u8; 64]) -> bool,
) -> Result<(FretbHeader, [Option<SectionEntry>; MAX_SECTIONS]), LoadError> {
    verify_fretb_envelope_for_role(
        raw_file,
        None,
        expected_binding_hash,
        profile,
        digest_blake3_128,
        verify_ed25519,
    )
}

/// Like [`verify_fretb_envelope`], with an optional role constraint checked after
/// integrity and signature verification, before a stale ABI can permit recovery.
pub fn verify_fretb_envelope_for_role(
    raw_file: &[u8],
    expected_role: Option<BundleRole>,
    expected_binding_hash: Option<[u8; 16]>,
    profile: &MountProfile,
    digest_blake3_128: impl Fn(&[u8; 16], &[u8], &[u8]) -> [u8; 16],
    verify_ed25519: impl Fn(&[u8; FRETB_ED25519_MSG_LEN], &[u8; 64]) -> bool,
) -> Result<(FretbHeader, [Option<SectionEntry>; MAX_SECTIONS]), LoadError> {
    if raw_file.len() < FRETB_HEADER_LEN {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let r = SafeBytes(raw_file);
    if r.slice(0, 8) != Some(&FRETB_MAGIC) {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let role = match r.u8_at(8) {
        Some(1) => BundleRole::App,
        Some(2) => BundleRole::Mod,
        _ => return Err(LoadError::InvalidHeaderOrDigest),
    };
    let max_bytes = match role {
        BundleRole::App => profile.max_app_bundle_bytes as usize,
        BundleRole::Mod => profile.max_mod_bundle_bytes as usize,
    };
    if raw_file.len() > max_bytes {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let flags = r.u8_at(9).ok_or(LoadError::InvalidHeaderOrDigest)?;
    if (flags & !(FRETB_FLAG_SIGNATURE | FRETB_FLAG_HDR)) != 0 {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let has_signature = (flags & FRETB_FLAG_SIGNATURE) != 0;
    let uses_hdr_color = (flags & FRETB_FLAG_HDR) != 0;

    if profile.require_ed25519_signature && !has_signature {
        return Err(LoadError::SignatureRequiredOrInvalid);
    }
    if role == BundleRole::Mod && uses_hdr_color && !profile.allow_mod_hdr_headroom {
        return Err(LoadError::ModPolicyOrBoundsViolation);
    }

    let section_count = r.u16_le(10).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let total_byte_len = r.u32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let total_usize = total_byte_len as usize;
    let sig_tail = if has_signature {
        FRETB_SIGNATURE_LEN
    } else {
        0
    };

    let body_len = total_usize
        .checked_sub(FRETB_HEADER_LEN)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if section_count == 0
        || (section_count as usize) > MAX_SECTIONS
        || (total_byte_len % 16) != 0
        || total_usize.checked_add(sig_tail) != Some(raw_file.len())
    {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let binding_hash = r.bytes16(16).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let presentation_hash = r.bytes16(32).ok_or(LoadError::InvalidHeaderOrDigest)?;
    let abi_contract = AbiContract::from_le_bytes(
        r.bytes16(FRETB_ABI_CONTRACT_OFFSET)
            .ok_or(LoadError::InvalidHeaderOrDigest)?,
    );
    let content_blake3_128 = r
        .bytes16(FRETB_DIGEST_OFFSET)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;

    let header_prefix = r
        .slice(0, FRETB_DIGEST_OFFSET)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    let body = r
        .slice(FRETB_HEADER_LEN, body_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if digest_blake3_128(DOMAIN_CONTENT, header_prefix, body) != content_blake3_128 {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let mut signature_verified = false;
    if has_signature && (profile.require_ed25519_signature || profile.verify_optional_signature) {
        let full_header = r
            .slice(0, FRETB_HEADER_LEN)
            .ok_or(LoadError::SignatureRequiredOrInvalid)?;
        let sig_bytes = r
            .bytes64(total_usize)
            .ok_or(LoadError::SignatureRequiredOrInvalid)?;
        let mut sig_msg = [0u8; FRETB_ED25519_MSG_LEN];
        let (domain, header) = sig_msg.split_at_mut(DOMAIN_ED25519.len());
        domain.copy_from_slice(DOMAIN_ED25519);
        header.copy_from_slice(full_header);
        if !verify_ed25519(&sig_msg, &sig_bytes) {
            return Err(LoadError::SignatureRequiredOrInvalid);
        }
        signature_verified = true;
    }

    // Authenticate integrity (BLAKE3) and provenance (Ed25519) before inspecting
    // header business fields so corrupted local cache headers report recoverable
    // `InvalidHeaderOrDigest` instead of fatal `BindingOrVersionMismatch`.
    if let Some(expected) = expected_binding_hash
        && binding_hash != expected
    {
        return Err(LoadError::BindingOrVersionMismatch);
    }

    if expected_role.is_some_and(|expected| role != expected) {
        return Err(LoadError::ModForbiddenBinarySection);
    }
    if !abi_contract.supported_by(SUPPORTED_ABI_MINOR) {
        return Err(LoadError::IncompatibleAbiFingerprint);
    }

    let mut prev_end = FRETB_HEADER_LEN
        .checked_add((section_count as usize) * SECTION_ENTRY_LEN)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    if prev_end > total_usize {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let mut prev_kind_raw: u16 = 0;
    let mut seen_mask: u64 = 0;
    let mut seen_ink_pool = crate::theme_patch::InkPoolCounts::default();
    let mut types: &[u8] = &[];
    let mut symbols: &[u8] = &[];
    let mut dags: &[u8] = &[];
    let mut template_section: Option<(&[u8], u32)> = None;
    let mut template_summary = crate::rom_abi::TemplateRomSummary::default();
    let mut typography = crate::TypographyFeatures::default();
    let mut actual_features = if uses_hdr_color {
        ABI_FEAT_HDR_COLOR
    } else {
        0
    };
    let mut seen_wire_table = None;
    let mut seen_scope_table: Option<crate::state_scope::VerifiedStateScopeTable<'_>> = None;
    let mut seen_theme_patch_count: u32 = 0;
    let mut entries = [None; MAX_SECTIONS];
    for (i, slot) in entries.iter_mut().enumerate().take(section_count as usize) {
        let ent_off = FRETB_HEADER_LEN + i * SECTION_ENTRY_LEN;
        let kind_raw = r.u16_le(ent_off).ok_or(LoadError::InvalidHeaderOrDigest)?;
        let version = r
            .u16_le(ent_off + 2)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let elem_cnt = r
            .u32_le(ent_off + 4)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        let sec_off = r
            .u32_le(ent_off + 8)
            .ok_or(LoadError::InvalidHeaderOrDigest)? as usize;
        let sec_len = r
            .u32_le(ent_off + 12)
            .ok_or(LoadError::InvalidHeaderOrDigest)? as usize;

        let kind = SectionKind::from_u16(kind_raw).ok_or(LoadError::InvalidHeaderOrDigest)?;
        if version != EXPECTED_SECTION_VERSION || kind_raw <= prev_kind_raw || sec_len == 0 {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        prev_kind_raw = kind_raw;
        seen_mask |= kind.bit();

        let expected_off = align16(prev_end).ok_or(LoadError::InvalidHeaderOrDigest)?;
        if sec_off != expected_off || !r.is_all_zero(prev_end, expected_off) {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        prev_end = sec_off
            .checked_add(sec_len)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        if prev_end > total_usize {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if kind == SectionKind::StaticAdmission && sec_len != STATIC_ADMISSION_LEN {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        if role == BundleRole::Mod
            && matches!(
                kind,
                SectionKind::HostBusBindings
                    | SectionKind::TemplateRom
                    | SectionKind::I18nCatalog
                    | SectionKind::ControllerWireTable
                    | SectionKind::StateScopeTable
                    | SectionKind::ThemePatchTable
            )
        {
            return Err(LoadError::ModForbiddenBinarySection);
        }
        if role == BundleRole::App && kind == SectionKind::ModOverrides {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let section = r
            .slice(sec_off, sec_len)
            .ok_or(LoadError::InvalidHeaderOrDigest)?;
        actual_features |= typography.observe(kind, section, role)?;
        match kind {
            SectionKind::TypeAndSchemaTable => types = section,
            SectionKind::StringAndSymPool => symbols = section,
            SectionKind::FlatExprDag => {
                dags = section;
                actual_features |= crate::flat_expr_dag_features(section, role)?;
            }
            SectionKind::InkAndGradient => {
                let ir = SafeBytes(section);
                let inks = ir.u32_le(0).ok_or(LoadError::InvalidHeaderOrDigest)?;
                let grads = ir.u32_le(4).ok_or(LoadError::InvalidHeaderOrDigest)?;
                let images = ir.u32_le(8).ok_or(LoadError::InvalidHeaderOrDigest)?;
                let reserved = ir.u32_le(12).ok_or(LoadError::InvalidHeaderOrDigest)?;
                let expected_bytes = crate::ink_and_text::INK_POOL_HEADER_LEN
                    .checked_add(
                        (inks as usize)
                            .checked_mul(crate::ink_and_text::STATIC_RGBA_LEN)
                            .ok_or(LoadError::InvalidHeaderOrDigest)?,
                    )
                    .and_then(|v| {
                        v.checked_add(
                            (grads as usize)
                                .checked_mul(crate::ink_and_text::GRADIENT_TEMPLATE_LEN)?,
                        )
                    })
                    .and_then(|v| {
                        v.checked_add(
                            (images as usize)
                                .checked_mul(crate::ink_and_text::BG_IMAGE_TEMPLATE_LEN)?,
                        )
                    })
                    .ok_or(LoadError::InvalidHeaderOrDigest)?;
                if reserved != 0 || expected_bytes != section.len() {
                    return Err(LoadError::InvalidHeaderOrDigest);
                }
                seen_ink_pool = crate::theme_patch::InkPoolCounts::new(inks, grads);
            }
            SectionKind::SkinAndKeyframe => crate::rom_abi::verify_skin_and_keyframes(
                section,
                elem_cnt,
                role,
                &profile.admission_limits,
            )?,
            SectionKind::TemplateRom => {
                template_section = Some((section, elem_cnt));
                template_summary = crate::rom_abi::verify_template_rom(
                    section,
                    elem_cnt,
                    &profile.admission_limits,
                )?;
            }
            SectionKind::ModOverrides => {
                crate::rom_abi::verify_mod_overrides(section, elem_cnt, &profile.admission_limits)?
            }
            SectionKind::ControllerWireTable => {
                let verified = crate::wire::verify_controller_wire_table(
                    section,
                    elem_cnt,
                    role,
                    &profile.admission_limits,
                )?;
                verified.verify_symbols(symbols)?;
                actual_features |= verified.required_features();
                seen_wire_table = Some(verified);
            }
            SectionKind::StateScopeTable => {
                let verified = crate::state_scope::verify_state_scope_table(
                    section,
                    elem_cnt,
                    role,
                    &profile.admission_limits,
                )?;
                actual_features |= ABI_FEAT_STATE_SCOPE_TABLE;
                seen_scope_table = Some(verified);
            }
            SectionKind::ThemePatchTable => {
                let verified = crate::theme_patch::verify_theme_patch_table_with_ink_bounds(
                    section,
                    elem_cnt,
                    role,
                    uses_hdr_color,
                    seen_ink_pool,
                    &profile.admission_limits,
                )?;
                actual_features |= ABI_FEAT_THEME_PATCH_TABLE;
                seen_theme_patch_count = verified.context_count();
            }
            _ => {}
        }

        *slot = Some(SectionEntry {
            kind,
            version,
            elem_count: elem_cnt,
            byte_offset: sec_off as u32,
            byte_len: sec_len as u32,
        });
    }

    if let Some((section, count)) = template_section {
        crate::rom_abi::verify_template_bindings(section, count, symbols, dags, types)?;
    }
    actual_features |= template_summary.features;
    let custom_count = seen_wire_table.as_ref().map_or(
        0,
        crate::VerifiedControllerWireTable::custom_attachment_count,
    );
    if custom_count != template_summary.custom_wire_record_count
        || template_summary
            .max_custom_wire_index
            .is_some_and(|idx| idx >= custom_count)
        || template_summary
            .max_wire_sparse_edge_index
            .is_some_and(|idx| {
                seen_wire_table
                    .as_ref()
                    .is_none_or(|table| idx >= table.sparse_edge_count())
            })
        || seen_wire_table.as_ref().is_some_and(|table| {
            template_summary.wire_record_count != 0
                && table.attachment_count().checked_add(custom_count)
                    != Some(template_summary.wire_record_count)
        })
    {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    let siblings = template_summary.features & ABI_FEAT_SIBLING_WATCH != 0;
    if siblings != seen_scope_table.is_some_and(|table| table.has_sibling_watches()) {
        return Err(LoadError::InvalidHeaderOrDigest);
    }
    if siblings || template_summary.imported_scope_count != 0 || custom_count != 0 {
        let (rom_sec, component_count) =
            template_section.ok_or(LoadError::InvalidHeaderOrDigest)?;
        crate::rom_abi::verify_template_references(
            rom_sec,
            component_count,
            seen_scope_table.as_ref(),
            seen_wire_table.as_ref(),
        )?;
    }
    if let Some(max_ctx_id) = template_summary.max_theme_patch_context_id
        && u32::from(max_ctx_id) > seen_theme_patch_count
    {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let expected_total = align16(prev_end).ok_or(LoadError::InvalidHeaderOrDigest)?;
    if expected_total != total_usize || !r.is_all_zero(prev_end, total_usize) {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    let required = match role {
        BundleRole::App => REQUIRED_APP_SECTIONS,
        BundleRole::Mod => REQUIRED_MOD_SECTIONS,
    };
    if (seen_mask & required) != required {
        return Err(LoadError::InvalidHeaderOrDigest);
    }

    if actual_features & !abi_contract.required_features != 0 {
        return Err(LoadError::IncompatibleAbiFingerprint);
    }
    Ok((
        FretbHeader {
            role,
            signature_verified,
            uses_hdr_color,
            section_count,
            total_byte_len,
            binding_hash,
            presentation_hash,
            abi_contract,
            content_blake3_128,
        },
        entries,
    ))
}

/// Verified `.fretpak` Mod archive envelope together with its entry-0 `.fretb` header and directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedModFretpak {
    bundle_offset: usize,
    bundle_len: usize,
    header: FretbHeader,
    sections: [Option<SectionEntry>; MAX_SECTIONS],
}

impl VerifiedModFretpak {
    /// Returns the byte offset of entry zero within the archive.
    #[inline]
    pub const fn bundle_offset(&self) -> usize {
        self.bundle_offset
    }

    /// Returns the embedded bundle length in bytes.
    #[inline]
    pub const fn bundle_len(&self) -> usize {
        self.bundle_len
    }

    /// Returns the verified header of the embedded Mod.
    #[inline]
    pub const fn header(&self) -> FretbHeader {
        self.header
    }

    /// Borrows the embedded directory with unused slots set to `None`.
    #[inline]
    pub const fn sections(&self) -> &[Option<SectionEntry>; MAX_SECTIONS] {
        &self.sections
    }
}

/// Verifies a `.fretpak` Mod archive and its embedded entry-0 `.fretb` bundle end-to-end.
///
/// Enforces `BundleRole::Mod` on entry 0 (rejecting smuggled `App` bundles with `E610`) and
/// applies all Mod isolation rules (no `@wire`, `state_scope`, `@theme(patch:)`, forged
/// `PseudoStateMask` bits, or over-budget LUTs).
pub fn verify_mod_fretpak_bundle(
    raw_pak: &[u8],
    expected_target_pkg_hash: Option<[u8; 16]>,
    profile: &MountProfile,
    digest_domain_blake3_128: impl Fn(&[u8; 16], &[u8], &[u8]) -> [u8; 16],
    digest_payload_blake3_128: impl Fn(&[u8]) -> [u8; 16],
    verify_ed25519: impl Fn(&[u8; FRETB_ED25519_MSG_LEN], &[u8; 64]) -> bool,
) -> Result<VerifiedModFretpak, LoadError> {
    let (bundle_offset, bundle_len) = verify_fretpak_envelope(
        raw_pak,
        profile.max_mod_pak_bytes,
        &digest_domain_blake3_128,
        digest_payload_blake3_128,
    )?;
    let bundle_bytes = SafeBytes(raw_pak)
        .slice(bundle_offset, bundle_len)
        .ok_or(LoadError::InvalidHeaderOrDigest)?;
    // Early-reject smuggled `App` bundles before invoking full App envelope checks (`P2-1`).
    if bundle_bytes.get(8) == Some(&(BundleRole::App as u8)) {
        return Err(LoadError::ModForbiddenBinarySection);
    }
    let (header, sections) = verify_fretb_envelope(
        bundle_bytes,
        expected_target_pkg_hash,
        profile,
        &digest_domain_blake3_128,
        verify_ed25519,
    )?;
    if header.role != BundleRole::Mod {
        return Err(LoadError::ModForbiddenBinarySection);
    }
    Ok(VerifiedModFretpak {
        bundle_offset,
        bundle_len,
        header,
        sections,
    })
}
