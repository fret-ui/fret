#![forbid(unsafe_code)]

use fret_loader::*;

mod support;

use support::{build_fretb, fake_digest_parts};

const INVALID_ROM: LoadError = LoadError::InvalidHeaderOrDigest;

#[test]
fn flip_reuses_the_frozen_motion_record_without_loosening_reserved_fields() {
    assert_eq!(ROM_MOTION_TRACK_LEN, 52);
    let mut valid = [0u8; ROM_MOTION_TRACK_LEN];
    valid[0..4].copy_from_slice(&160.0f32.to_le_bytes());
    valid[8..12].copy_from_slice(&1.0f32.to_le_bytes());
    valid[12..14].copy_from_slice(&ROM_MOTION_FLIP.to_le_bytes());
    valid[24..26].copy_from_slice(&u16::MAX.to_le_bytes());
    valid[32..36].copy_from_slice(&1u32.to_le_bytes());
    for offset in [36, 40, 44, 48] {
        valid[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    }
    assert!(RomMotionTiming::decode(&valid).is_ok());
    let mut scale = valid;
    scale[12..14].copy_from_slice(&(ROM_MOTION_FLIP | ROM_MOTION_FLIP_SCALE).to_le_bytes());
    assert!(RomMotionTiming::decode(&scale).is_ok());
    for (offset, bytes) in [
        (0, f32::NAN.to_le_bytes().to_vec()),
        (0, (-1.0f32).to_le_bytes().to_vec()),
        (0, 60_001.0f32.to_le_bytes().to_vec()),
        (4, 1.0f32.to_le_bytes().to_vec()),
        (8, 2.0f32.to_le_bytes().to_vec()),
        (12, ROM_MOTION_FLIP_SCALE.to_le_bytes().to_vec()),
        (
            12,
            (ROM_MOTION_FLIP | ROM_MOTION_ENTER).to_le_bytes().to_vec(),
        ),
        (
            12,
            (ROM_MOTION_FLIP | ROM_MOTION_EXIT).to_le_bytes().to_vec(),
        ),
        (
            12,
            (ROM_MOTION_FLIP | ROM_MOTION_KEEP).to_le_bytes().to_vec(),
        ),
        (
            12,
            (ROM_MOTION_FLIP | ROM_MOTION_INFINITE)
                .to_le_bytes()
                .to_vec(),
        ),
        (
            12,
            (ROM_MOTION_FLIP | ROM_MOTION_CHOREOGRAPHY)
                .to_le_bytes()
                .to_vec(),
        ),
        (24, 0u16.to_le_bytes().to_vec()),
        (26, 1u16.to_le_bytes().to_vec()),
        (28, u32::MAX.to_le_bytes().to_vec()),
        (32, u32::MAX.to_le_bytes().to_vec()),
        (36, 0u32.to_le_bytes().to_vec()),
        (40, 0u32.to_le_bytes().to_vec()),
        (48, 0u32.to_le_bytes().to_vec()),
    ] {
        let mut invalid = valid;
        invalid[offset..offset + bytes.len()].copy_from_slice(&bytes);
        assert!(
            RomMotionTiming::decode(&invalid).is_err(),
            "accepted field at {offset}: {bytes:?}"
        );
    }
}

fn verify_rom_section(kind: SectionKind, count: u32, bytes: &[u8]) -> Result<(), LoadError> {
    let mut sections: Vec<(SectionKind, u32, &[u8])> = vec![
        (SectionKind::StaticAdmission, 1, &[0; STATIC_ADMISSION_LEN]),
        (SectionKind::StringAndSymPool, 1, b"symbols"),
        (kind, count, bytes),
    ];
    let role = if kind == SectionKind::ModOverrides {
        BundleRole::Mod
    } else {
        sections.push((SectionKind::HostBusBindings, 0, &[0; HOST_BUS_HEADER_LEN]));
        if kind != SectionKind::TemplateRom {
            sections.push((SectionKind::TemplateRom, 0, &[0; 16]));
        }
        BundleRole::App
    };
    sections.sort_unstable_by_key(|&(kind, _, _)| kind as u16);
    let file = build_fretb(role, 0, [0; 16], &sections, None);
    verify_fretb_envelope(
        &file,
        None,
        &MountProfile::default(),
        fake_digest_parts,
        |_, _| false,
    )
    .map(|_| ())
}

fn append_rom_record(
    bytes: &mut Vec<u8>,
    tag: RomRecordTag,
    subtree_count: u32,
    flags: u16,
    refs: &[u32],
    payload: &[u32],
) {
    bytes.extend(tag.to_le_bytes());
    bytes.extend(u16::try_from(refs.len()).unwrap().to_le_bytes());
    bytes.extend(subtree_count.to_le_bytes());
    bytes.extend([0; 8]);
    bytes.extend(flags.to_le_bytes());
    bytes.extend(u16::try_from(payload.len()).unwrap().to_le_bytes());
    for word in refs.iter().chain(payload) {
        bytes.extend(word.to_le_bytes());
    }
}

const COMPONENT_OWNER: usize = 16;
const COMPONENT_ROOT: usize = COMPONENT_OWNER + ROM_OWNER_HEADER_LEN + 4;
const COMPONENT_NODE: usize = COMPONENT_ROOT + 2 * ROM_TREE_RECORD_LEN;
const NODE_BODY: usize = COMPONENT_NODE + ROM_TREE_RECORD_LEN;
const FILL_SLOT: usize = NODE_BODY + ROM_TREE_RECORD_LEN;
const SECOND_NODE: usize = FILL_SLOT + ROM_TREE_RECORD_LEN + 4; // The fill has one binding reference.
const BINDING_ROW: usize = SECOND_NODE + ROM_TREE_RECORD_LEN;
const EXPORT_ROW: usize = BINDING_ROW + ROM_BINDING_LEN;
const SURVIVOR_ROW: usize = EXPORT_ROW + 24;
const GLOBAL_OWNER: usize = SURVIVOR_ROW + 24;
const GLOBAL_ROOT: usize = GLOBAL_OWNER + ROM_OWNER_HEADER_LEN + 4;

fn template_rom_fixture() -> Vec<u8> {
    let mut bytes = [1u32, 1, 1, 1].map(u32::to_le_bytes).concat();
    bytes.extend([0; 8]);
    bytes.extend(1u32.to_le_bytes()); // One binding.
    bytes.extend(6u32.to_le_bytes());
    for (tag, span, flags, refs) in [
        (RomRecordTag::Component, 6, 0, &[][..]),
        (RomRecordTag::ComponentBody, 5, 0, &[]),
        (
            RomRecordTag::Node,
            3,
            ROM_NODE_CLIP_X | ROM_NODE_DECORATIVE,
            &[],
        ),
        (RomRecordTag::NodeBody, 2, 0, &[]),
        (RomRecordTag::FillSlot, 1, ROM_FILL_RELAY, &[0]),
        (RomRecordTag::Node, 1, 0, &[]),
    ] {
        append_rom_record(&mut bytes, tag, span, flags, refs, &[]);
    }
    bytes.extend([0; ROM_BINDING_LEN + 48]); // Binding, export, and survivor rows.
    bytes.extend(1u16.to_le_bytes()); // A second owner with a distinct ID.
    bytes.extend([0; ROM_OWNER_HEADER_LEN - 2]);
    bytes.extend(1u32.to_le_bytes());
    append_rom_record(&mut bytes, RomRecordTag::State, 1, 0, &[], &[]);
    bytes
}

fn verify_template_fixture(bytes: &[u8]) -> Result<(), LoadError> {
    verify_rom_section(SectionKind::TemplateRom, 1, bytes)
}

#[test]
fn template_rom_rejects_unknown_tags_wrong_roots_and_owner_kinds() {
    let rom = template_rom_fixture();
    assert_eq!(verify_template_fixture(&rom), Ok(()));
    for (offset, tag) in [
        (COMPONENT_NODE, u16::MAX),
        (GLOBAL_ROOT, 82),
        (COMPONENT_ROOT, RomRecordTag::State as u16),
        (GLOBAL_ROOT, RomRecordTag::Component as u16),
    ] {
        let mut corrupt = rom.clone();
        corrupt[offset..offset + 2].copy_from_slice(&tag.to_le_bytes());
        assert_eq!(
            verify_template_fixture(&corrupt),
            Err(INVALID_ROM),
            "tag at {offset}"
        );
    }
    for (offset, kind) in [
        (COMPONENT_OWNER, DagOwnerKind::AppSkin),
        (GLOBAL_OWNER, DagOwnerKind::ModOverride),
    ] {
        let mut corrupt = rom.clone();
        corrupt[offset + 2] = kind as u8;
        assert_eq!(
            verify_template_fixture(&corrupt),
            Err(INVALID_ROM),
            "owner at {offset}"
        );
    }
}

#[test]
fn template_rom_checks_preorder_spans_and_local_binding_indices() {
    let rom = template_rom_fixture();
    for (offset, value) in [
        (COMPONENT_ROOT - 4, 0u32), // Missing root.
        (COMPONENT_ROOT + 4, 5),    // A second root fits in the declared count.
        (COMPONENT_ROOT + 4, 7),    // Root extends past the declared count.
        (COMPONENT_NODE + 4, 0),    // A subtree must contain its own record.
        (NODE_BODY + 4, 3),         // A child extends into its parent's sibling.
        (FILL_SLOT + 4, u32::MAX),
        (FILL_SLOT + ROM_TREE_RECORD_LEN, 1), // Binding index equals the local count.
    ] {
        let mut corrupt = rom.clone();
        corrupt[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(
            verify_template_fixture(&corrupt),
            Err(INVALID_ROM),
            "word at {offset}"
        );
    }
}

#[test]
fn template_rom_checks_reserved_fields_and_node_and_fill_flags() {
    let rom = template_rom_fixture();
    for offset in [
        COMPONENT_OWNER + 3,
        GLOBAL_OWNER + 3,
        BINDING_ROW + 14,
        EXPORT_ROW + 17,
        SURVIVOR_ROW + 20,
    ] {
        let mut corrupt = rom.clone();
        corrupt[offset] = 1;
        assert_eq!(
            verify_template_fixture(&corrupt),
            Err(INVALID_ROM),
            "reserved byte at {offset}"
        );
    }
    for (offset, flags) in [
        (COMPONENT_NODE + 16, ROM_NODE_DECORATIVE | (1 << 15)),
        (COMPONENT_NODE + 16, ROM_NODE_COMPONENT | ROM_NODE_TEXT),
        (COMPONENT_NODE + 16, ROM_NODE_TEXT | ROM_NODE_ITEM_GROUP),
        (FILL_SLOT + 16, ROM_FILL_RELAY | (1 << 1)),
    ] {
        let mut corrupt = rom.clone();
        corrupt[offset..offset + 2].copy_from_slice(&flags.to_le_bytes());
        assert_eq!(
            verify_template_fixture(&corrupt),
            Err(INVALID_ROM),
            "flags at {offset}"
        );
    }
}

#[test]
fn template_rom_checks_local_output_port_shape_and_slot_uniqueness() {
    let mut rom = template_rom_fixture();
    rom[SECOND_NODE + 18..SECOND_NODE + 20].copy_from_slice(&6u16.to_le_bytes());
    let ports = [0u32, 0, u32::from(TY_BOOL_ID), 0, 1, u32::from(TY_INT_ID)];
    rom.splice(
        BINDING_ROW..BINDING_ROW,
        ports.map(u32::to_le_bytes).into_iter().flatten(),
    );
    assert_eq!(verify_template_fixture(&rom), Ok(()));

    let mut corrupt = rom.clone();
    corrupt[SECOND_NODE + 16..SECOND_NODE + 18].copy_from_slice(&ROM_NODE_COMPONENT.to_le_bytes());
    assert_eq!(verify_template_fixture(&corrupt), Err(INVALID_ROM));

    let second_slot = BINDING_ROW + 16;
    rom[second_slot..second_slot + 4].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(verify_template_fixture(&rom), Err(INVALID_ROM));
}

#[test]
fn template_rom_rejects_truncated_subtrees_and_binding_tables() {
    let rom = template_rom_fixture();
    for end in [
        NODE_BODY,
        SECOND_NODE - 1,
        SECOND_NODE + 1,
        EXPORT_ROW - 1,
        rom.len() - 1,
    ] {
        assert_eq!(
            verify_template_fixture(&rom[..end]),
            Err(INVALID_ROM),
            "prefix length {end}"
        );
    }
}

#[test]
fn template_rom_uses_the_mount_depth_limit() {
    for (depth, expected) in [
        (128u32, Ok(())),
        (129, Err(LoadError::QuotaExceededFailClosed)),
    ] {
        let mut rom = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
        rom.extend([0; ROM_OWNER_HEADER_LEN]);
        rom.extend(depth.to_le_bytes());
        append_rom_record(&mut rom, RomRecordTag::Component, depth, 0, &[], &[]);
        for span in (1..depth).rev() {
            append_rom_record(&mut rom, RomRecordTag::NodeBody, span, 0, &[], &[]);
        }
        assert_eq!(verify_template_fixture(&rom), expected);
    }
}

#[test]
fn motion_tables_reject_reserved_bits_illegal_flags_and_truncated_tracks() {
    let track = [0; ROM_MOTION_TRACK_LEN];
    let mut styles = [0u32, 1, 0, 0].map(u32::to_le_bytes).concat();
    let style_track = styles.len();
    styles.extend(track);

    let mut overrides = [1u32, 0, 0, 0].map(u32::to_le_bytes).concat();
    overrides.extend([0; 28]);
    overrides[16 + 17] = 1; // Peak concurrent tracks.
    overrides.extend(1u32.to_le_bytes());
    let override_track = overrides.len();
    overrides.extend(track);
    overrides.extend(1u32.to_le_bytes());
    append_rom_record(&mut overrides, RomRecordTag::ModPartBody, 1, 0, &[], &[]);

    for (kind, count, track_offset, valid) in [
        (SectionKind::SkinAndKeyframe, 0, style_track, styles),
        (SectionKind::ModOverrides, 1, override_track, overrides),
    ] {
        assert_eq!(verify_rom_section(kind, count, &valid), Ok(()));
        for (field, value) in [
            (12, 1u16 << 10),
            (12, ROM_MOTION_ENTER | ROM_MOTION_EXIT),
            (26, 1),
        ] {
            let mut corrupt = valid.clone();
            let offset = track_offset + field;
            corrupt[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                verify_rom_section(kind, count, &corrupt),
                Err(INVALID_ROM),
                "{kind:?} at {field}"
            );
        }
        let end = track_offset + ROM_MOTION_TRACK_LEN - 1;
        assert_eq!(
            verify_rom_section(kind, count, &valid[..end]),
            Err(INVALID_ROM)
        );
    }
}

// Test nominal TypeTable fixture:
// 32: Struct Point { x: Number (3), y: Number (3) } -> PUBLIC
// 33: SecretWrap(String = 11) -> OUTER_SECRET
// 34: Struct AccountProfile { username: String (11), api_key: 33, nick: String? (11|0x8000), opt_key: 33|0x8000 } -> CONTAINS_SECRET
// 35: SecretWrap(Point = 32) -> OUTER_SECRET
// 36: SecretWrap(Point? = 32|0x8000) -> OUTER_SECRET
// 37: SecretWrap(Number = 3) -> OUTER_SECRET
// 38: SecretWrap(Number? = 3|0x8000) -> OUTER_SECRET
// 39: SecretWrap(Int = 1) -> OUTER_SECRET
// 40: SecretWrap(Int? = 1|0x8000) -> OUTER_SECRET
// 41: SecretWrap(Bool = 0) -> OUTER_SECRET
// 42: SecretWrap(AccountProfile = 34) -> OUTER_SECRET
// 43: SecretWrap(AccountProfile? = 34|0x8000) -> OUTER_SECRET
// 44: SecretWrap(String? = 11|0x8000) -> OUTER_SECRET
// 45: SecretWrap(RichSpan = 12) -> OUTER_SECRET
// 46: SecretWrap(RichText = 13) -> OUTER_SECRET
// 47: List<RichSpan (12)> -> PUBLIC
// 48: List<SecretWrap(RichSpan) = 45> -> CONTAINS_SECRET
// 49: List<Int (1)> -> PUBLIC
// 50: Enum AuthEvent { PublicNote(0: String), SecretLogin(1: Secret<String>), UnitIdle(300), BigPayload(301: String) } -> CONTAINS_SECRET
// 51: SecretWrap(List<Int> = 49) -> OUTER_SECRET
// 52: SecretWrap(List<Int>? = 49|0x8000) -> OUTER_SECRET
// 53: SecretWrap(List<RichSpan>? = 47|0x8000) -> OUTER_SECRET

const TY_POINT: u16 = 32;
const TY_SEC_STRING: u16 = 33;
const TY_ACCOUNT: u16 = 34;
const TY_SEC_POINT: u16 = 35;
const TY_SEC_OPT_POINT: u16 = 36;
const TY_SEC_NUMBER: u16 = 37;
const TY_SEC_OPT_NUMBER: u16 = 38;
const TY_SEC_INT: u16 = 39;
const TY_SEC_OPT_INT: u16 = 40;
const TY_SEC_BOOL: u16 = 41;
const TY_SEC_ACCOUNT: u16 = 42;
const TY_SEC_OPT_ACCOUNT: u16 = 43;
const TY_SEC_OPT_STRING: u16 = 44;
const TY_SEC_RICH_SPAN: u16 = 45;
const TY_SEC_RICH_TEXT: u16 = 46;
const TY_LIST_RICH_SPAN: u16 = 47;
const TY_LIST_SEC_RICH_SPAN: u16 = 48;
const TY_LIST_INT: u16 = 49;
const TY_AUTH_EVENT: u16 = 50;
const TY_SEC_LIST_INT: u16 = 51;
const TY_SEC_OPT_LIST_INT: u16 = 52;
const TY_SEC_OPT_LIST_RICH_SPAN: u16 = 53;
const TY_GRADIENT_STOP: u16 = 54;
const TY_GRADIENT_STOPS: u16 = 55;
const TY_CENTER: u16 = 56;
const TY_KEY_PAIR: u16 = 57;
const TY_KEY_LABELS: u16 = 58;
const TY_KEY_LOCALE: u16 = 59;
const TY_LIST_ACCOUNT: u16 = 60;
const TY_TABLE: u16 = 61;

fn fixture_unwrap_secret(ty: u16) -> Option<u16> {
    if (ty & NULLABLE_TYPE_BIT) != 0 {
        return None;
    }
    match ty {
        TY_SEC_STRING => Some(TY_STRING_ID),
        TY_SEC_POINT => Some(TY_POINT),
        TY_SEC_OPT_POINT => Some(TY_POINT | NULLABLE_TYPE_BIT),
        TY_SEC_NUMBER => Some(TY_NUMBER_ID),
        TY_SEC_OPT_NUMBER => Some(TY_NUMBER_ID | NULLABLE_TYPE_BIT),
        TY_SEC_INT => Some(TY_INT_ID),
        TY_SEC_OPT_INT => Some(TY_INT_ID | NULLABLE_TYPE_BIT),
        TY_SEC_BOOL => Some(TY_BOOL_ID),
        TY_SEC_ACCOUNT => Some(TY_ACCOUNT),
        TY_SEC_OPT_ACCOUNT => Some(TY_ACCOUNT | NULLABLE_TYPE_BIT),
        TY_SEC_OPT_STRING => Some(TY_STRING_ID | NULLABLE_TYPE_BIT),
        TY_SEC_RICH_SPAN => Some(TY_RICH_SPAN_ID),
        TY_SEC_RICH_TEXT => Some(TY_RICH_TEXT_ID),
        TY_SEC_LIST_INT => Some(TY_LIST_INT),
        TY_SEC_OPT_LIST_INT => Some(TY_LIST_INT | NULLABLE_TYPE_BIT),
        TY_SEC_OPT_LIST_RICH_SPAN => Some(TY_LIST_RICH_SPAN | NULLABLE_TYPE_BIT),
        _ => None,
    }
}

fn fixture_nominal_kind(ty: u16) -> Option<NominalTypeKind> {
    if (ty & NULLABLE_TYPE_BIT) != 0 || ty < FIRST_NOMINAL_TYPE_ID {
        return None;
    }
    match ty {
        TY_TABLE => Some(NominalTypeKind::KeyedTable),
        TY_POINT | TY_ACCOUNT => Some(NominalTypeKind::Struct),
        TY_LIST_RICH_SPAN
        | TY_LIST_SEC_RICH_SPAN
        | TY_LIST_INT
        | TY_LIST_ACCOUNT
        | TY_GRADIENT_STOPS
        | TY_KEY_LABELS => Some(NominalTypeKind::List),
        TY_GRADIENT_STOP | TY_CENTER | TY_KEY_PAIR | TY_KEY_LOCALE => Some(NominalTypeKind::Tuple),
        TY_AUTH_EVENT => Some(NominalTypeKind::Enum),
        TY_SEC_STRING
        | TY_SEC_POINT
        | TY_SEC_OPT_POINT
        | TY_SEC_NUMBER
        | TY_SEC_OPT_NUMBER
        | TY_SEC_INT
        | TY_SEC_OPT_INT
        | TY_SEC_BOOL
        | TY_SEC_ACCOUNT
        | TY_SEC_OPT_ACCOUNT
        | TY_SEC_OPT_STRING
        | TY_SEC_RICH_SPAN
        | TY_SEC_RICH_TEXT
        | TY_SEC_LIST_INT
        | TY_SEC_OPT_LIST_INT
        | TY_SEC_OPT_LIST_RICH_SPAN => Some(NominalTypeKind::SecretWrap),
        _ => None,
    }
}

fn fixture_nominal_taint(base_ty: u16) -> Option<u8> {
    match base_ty {
        TY_TABLE | TY_POINT | TY_LIST_RICH_SPAN | TY_LIST_INT | TY_GRADIENT_STOP
        | TY_GRADIENT_STOPS | TY_CENTER | TY_KEY_PAIR | TY_KEY_LABELS | TY_KEY_LOCALE => {
            Some(TAINT_PUBLIC)
        }
        TY_ACCOUNT | TY_LIST_ACCOUNT | TY_LIST_SEC_RICH_SPAN | TY_AUTH_EVENT => {
            Some(TAINT_CONTAINS_SECRET)
        }
        TY_SEC_STRING
        | TY_SEC_POINT
        | TY_SEC_OPT_POINT
        | TY_SEC_NUMBER
        | TY_SEC_OPT_NUMBER
        | TY_SEC_INT
        | TY_SEC_OPT_INT
        | TY_SEC_BOOL
        | TY_SEC_ACCOUNT
        | TY_SEC_OPT_ACCOUNT
        | TY_SEC_OPT_STRING
        | TY_SEC_RICH_SPAN
        | TY_SEC_RICH_TEXT
        | TY_SEC_LIST_INT
        | TY_SEC_OPT_LIST_INT
        | TY_SEC_OPT_LIST_RICH_SPAN => Some(TAINT_OUTER_SECRET),
        _ => None,
    }
}

fn fixture_coarse_ty(ty: u16) -> Option<u8> {
    if ty == TY_NULL_LITERAL {
        return Some(15);
    }
    let s1 = ty & !NULLABLE_TYPE_BIT;
    let base = fixture_unwrap_secret(s1).unwrap_or(s1) & !NULLABLE_TYPE_BIT;
    if base < FIRST_NOMINAL_TYPE_ID {
        builtin_coarse_ty(base)
    } else {
        match fixture_nominal_kind(base)? {
            NominalTypeKind::Enum => Some(11),
            NominalTypeKind::Struct
            | NominalTypeKind::Tuple
            | NominalTypeKind::List
            | NominalTypeKind::KeyedTable => Some(14),
            NominalTypeKind::SecretWrap => None,
        }
    }
}

fn fixture_source_ty(opcode: u8, arg_a: u16, _arg_b: u16) -> Option<u16> {
    match opcode {
        OP_CONST_SCALAR | OP_LOAD_EXTERN | OP_LOAD_PARAM => Some(arg_a),
        // Deliberately permissive so the verifier must enforce the frozen host table.
        OP_LOAD_TOKEN if arg_a == 1 => Some(TY_BOOL_ID),
        OP_LOAD_SCROLL_PROGRESS if arg_a <= 1 => Some(TY_RATIO_ID),
        OP_LOAD_SCROLL_CAN_SCROLL if arg_a <= 1 => Some(TY_BOOL_ID),
        _ => None,
    }
}

struct FixtureTypes;

impl DagTypeTable for FixtureTypes {
    fn kind(&self, ty: u16) -> Option<NominalTypeKind> {
        fixture_nominal_kind(ty)
    }

    fn inherent(&self, ty: u16) -> Option<u8> {
        fixture_nominal_taint(ty)
    }

    fn coarse(&self, ty: u16) -> Option<u8> {
        fixture_coarse_ty(ty)
    }

    fn slot_count(&self, ty: u16) -> Option<u16> {
        match ty {
            TY_TABLE | TY_POINT | TY_GRADIENT_STOP | TY_CENTER | TY_KEY_PAIR | TY_KEY_LOCALE => {
                Some(2)
            }
            TY_ACCOUNT => Some(4),
            TY_AUTH_EVENT => Some(302),
            _ => (self.kind(ty)? == NominalTypeKind::List).then_some(1),
        }
    }

    fn child(&self, ty: u16, slot: u16) -> Option<u16> {
        if slot == 0
            && let Some(inner) = fixture_unwrap_secret(ty)
        {
            return Some(inner);
        }
        match (ty, slot) {
            (TY_TABLE, 0) => Some(TY_U64_ID),
            (TY_TABLE, 1) => Some(TY_STRING_ID),
            (TY_POINT, 0 | 1) => Some(TY_NUMBER_ID),
            (TY_KEY_PAIR, 0 | 1) | (TY_KEY_LOCALE, 0) => Some(TY_STRING_ID),
            (TY_KEY_LOCALE, 1) => Some(TY_KEY_LABELS),
            (TY_KEY_LABELS, 0) => Some(TY_KEY_PAIR),
            (TY_ACCOUNT, 0) => Some(TY_STRING_ID),
            (TY_ACCOUNT, 1) => Some(TY_SEC_STRING),
            (TY_ACCOUNT, 2) => Some(TY_STRING_ID | NULLABLE_TYPE_BIT),
            (TY_ACCOUNT, 3) => Some(TY_SEC_STRING | NULLABLE_TYPE_BIT),
            (TY_LIST_RICH_SPAN, _) => Some(TY_RICH_SPAN_ID),
            (TY_LIST_SEC_RICH_SPAN, _) => Some(TY_SEC_RICH_SPAN),
            (TY_LIST_INT, _) => Some(TY_INT_ID),
            (TY_LIST_ACCOUNT, _) => Some(TY_ACCOUNT),
            (TY_AUTH_EVENT, 0 | 301) => Some(TY_STRING_ID),
            (TY_AUTH_EVENT, 1) => Some(TY_SEC_STRING),
            (TY_GRADIENT_STOPS, 0) => Some(TY_GRADIENT_STOP),
            (TY_GRADIENT_STOP, 0) => Some(TY_COLOR_ID),
            (TY_GRADIENT_STOP, 1) | (TY_CENTER, 0 | 1) => Some(TY_RATIO_ID),
            _ => None,
        }
    }

    fn secret_of(&self, inner: u16) -> Option<u16> {
        (TY_POINT..=TY_SEC_OPT_LIST_RICH_SPAN).find(|&ty| fixture_unwrap_secret(ty) == Some(inner))
    }
}

#[allow(clippy::too_many_arguments)]
fn enc_op(
    opcode: u8,
    a_reg: bool,
    b_reg: bool,
    c_reg: bool,
    out_ty: u16,
    arg_a: u16,
    arg_b: u16,
    arg_c: u16,
) -> [u8; 8] {
    let coarse = if opcode == OP_BRANCH_FALSE {
        0
    } else {
        fixture_coarse_ty(out_ty).unwrap()
    };
    let nullable = if opcode == OP_BRANCH_FALSE {
        false
    } else {
        (out_ty & NULLABLE_TYPE_BIT) != 0
    };
    let flags = (a_reg as u8)
        | ((b_reg as u8) << 1)
        | ((c_reg as u8) << 2)
        | ((coarse & 0x0F) << 3)
        | ((nullable as u8) << 7);
    let mut b = [0u8; 8];
    b[0] = opcode;
    b[1] = flags;
    b[2..4].copy_from_slice(&arg_a.to_le_bytes());
    b[4..6].copy_from_slice(&arg_b.to_le_bytes());
    b[6..8].copy_from_slice(&arg_c.to_le_bytes());
    b
}

fn run_app_dag(ops: &[[u8; 8]], exp_ty: u16, exp_taint: u8) -> Result<(), LoadError> {
    let mut raw = Vec::with_capacity(ops.len() * 8);
    for op in ops {
        raw.extend_from_slice(op);
    }
    verify_single_flat_expr_dag(
        &raw,
        DagVerification {
            role: BundleRole::App,
            owner_kind: DagOwnerKind::AppComponent,
            allow_mod_hdr_headroom: false,
            expected_result_ty_id: exp_ty,
            expected_result_taint: exp_taint,
        },
        &FixtureTypes,
        fixture_source_ty,
        |_, _, _, _| None,
    )
    .map(|_| ())
}

fn verify_mod_override(ops: &[[u8; 8]], result: u16) -> Result<(), LoadError> {
    verify_single_flat_expr_dag(
        ops.as_flattened(),
        DagVerification {
            role: BundleRole::Mod,
            owner_kind: DagOwnerKind::ModOverride,
            allow_mod_hdr_headroom: true,
            expected_result_ty_id: result,
            expected_result_taint: TAINT_PUBLIC,
        },
        &FixtureTypes,
        fixture_source_ty,
        |_, _, _, _| None,
    )
    .map(|_| ())
}

#[test]
fn mod_environment_loads_are_limited_to_accessibility_preferences_without_hdr_grant() {
    let verify = |binding, slot| {
        let op = enc_op(
            OP_LOAD_TOKEN,
            false,
            false,
            false,
            TY_BOOL_ID,
            binding,
            slot,
            0,
        );
        verify_single_flat_expr_dag(
            &op,
            DagVerification {
                role: BundleRole::Mod,
                owner_kind: DagOwnerKind::ModOverride,
                allow_mod_hdr_headroom: false,
                expected_result_ty_id: TY_BOOL_ID,
                expected_result_taint: TAINT_PUBLIC,
            },
            &FixtureTypes,
            fixture_source_ty,
            |_, _, _, _| None,
        )
        .map(|_| ())
    };
    for slot in [2, 3] {
        assert_eq!(verify(1, slot), Ok(()));
    }
    for (binding, slot) in [
        (0, 0),
        (1, 0),
        (1, 1),
        (1, 4),
        (1, 5),
        (1, 6),
        (1, 7),
        (1, 8),
        (1, 9),
    ] {
        assert_eq!(
            verify(binding, slot),
            Err(LoadError::ModPolicyOrBoundsViolation)
        );
    }
}

#[test]
fn key_chord_requires_public_typed_registers_and_an_app_component() {
    assert_eq!(OP_KEY_CHORD, 0x23);
    let result = TY_STRING_ID | NULLABLE_TYPE_BIT;
    let constant = |ty| enc_op(OP_CONST_SCALAR, false, false, false, ty, ty, 0, 0);
    let hint = constant(TY_STRING_ID);
    let command = constant(TY_BOOL_ID);
    let chord = |mode| enc_op(OP_KEY_CHORD, true, true, false, result, 0, 1, mode);
    for mode in [0, 1] {
        let ops = [hint, command, chord(mode)];
        assert_eq!(run_app_dag(&ops, result, TAINT_PUBLIC), Ok(()));
        assert_eq!(
            verify_mod_override(&ops, result),
            Err(LoadError::ModForbiddenBinarySection)
        );
    }
    let invalid = Err(LoadError::InvalidExprDagTopology);
    for mask in [0, 1, 2, 4, 5, 6, 7] {
        let mut op = chord(0);
        op[1] = (op[1] & !7) | mask;
        assert_eq!(
            run_app_dag(&[hint, command, op], result, TAINT_PUBLIC),
            invalid
        );
    }
    let load = |ty| enc_op(OP_LOAD_EXTERN, false, false, false, ty, ty, 0, 0);
    for ops in [
        [hint, command, chord(2)],
        [hint, command, chord(u16::MAX)],
        [command, hint, chord(0)],
        [hint, hint, chord(0)],
        [load(TY_SEC_STRING), command, chord(0)],
        [hint, load(TY_SEC_BOOL), chord(1)],
        [load(result), command, chord(1)],
    ] {
        assert_eq!(run_app_dag(&ops, result, TAINT_PUBLIC), invalid);
    }
    let spoken = enc_op(OP_KEY_CHORD, true, true, true, result, 0, 1, 2);
    let speech = |ty| run_app_dag(&[hint, command, load(ty), spoken], result, TAINT_PUBLIC);
    assert_eq!(speech(TY_KEY_LOCALE), Ok(()));
    for ty in [
        TY_KEY_PAIR,
        TY_KEY_LABELS,
        TY_KEY_LOCALE | NULLABLE_TYPE_BIT,
        TY_CENTER,
    ] {
        assert_eq!(speech(ty), invalid);
    }
}

#[test]
fn bounded_lookup_is_verified_for_its_register_mask_exact_types_and_owner() {
    assert_eq!(OP_BOUNDED_LOOKUP, 0x23);
    let constant = |ty| enc_op(OP_CONST_SCALAR, false, false, false, ty, ty, 0, 0);
    let list = enc_op(
        OP_MAKE_COMPOSITE,
        false,
        false,
        false,
        TY_LIST_INT,
        TY_LIST_INT,
        0,
        0,
    );
    let lookup = |result, field| enc_op(OP_BOUNDED_LOOKUP, true, false, true, result, 0, field, 1);
    let contains = lookup(TY_BOOL_ID, LOOKUP_CONTAINS);
    let ops = [list, constant(TY_INT_ID), contains];
    assert_eq!(run_app_dag(&ops, TY_BOOL_ID, TAINT_PUBLIC), Ok(()));
    for (role, owner_kind, error) in [
        (
            BundleRole::App,
            DagOwnerKind::AppSkin,
            LoadError::InvalidExprDagTopology,
        ),
        (
            BundleRole::Mod,
            DagOwnerKind::ModOverride,
            LoadError::ModForbiddenBinarySection,
        ),
        (
            BundleRole::Mod,
            DagOwnerKind::ModSkin,
            LoadError::ModForbiddenBinarySection,
        ),
    ] {
        assert_eq!(
            verify_single_flat_expr_dag(
                ops.as_flattened(),
                DagVerification {
                    role,
                    owner_kind,
                    allow_mod_hdr_headroom: false,
                    expected_result_ty_id: TY_BOOL_ID,
                    expected_result_taint: TAINT_PUBLIC,
                },
                &FixtureTypes,
                fixture_source_ty,
                |_, _, _, _| None,
            ),
            Err(error),
        );
    }
    let load = |ty| enc_op(OP_LOAD_PARAM, false, false, false, ty, ty, 0, 0);
    let invalid = Err(LoadError::InvalidExprDagTopology);
    for ops in [
        [list, constant(TY_U64_ID), contains],
        [
            load(TY_LIST_INT | NULLABLE_TYPE_BIT),
            constant(TY_INT_ID),
            contains,
        ],
        [load(TY_SEC_LIST_INT), constant(TY_INT_ID), contains],
        [list, load(TY_SEC_INT), contains],
        [list, load(TY_INT_ID | NULLABLE_TYPE_BIT), contains],
        [
            list,
            constant(TY_INT_ID),
            enc_op(
                OP_BOUNDED_LOOKUP,
                true,
                true,
                false,
                TY_BOOL_ID,
                0,
                1,
                LOOKUP_CONTAINS,
            ),
        ],
        [
            list,
            constant(TY_INT_ID),
            enc_op(
                OP_BOUNDED_LOOKUP,
                true,
                false,
                true,
                TY_BOOL_ID,
                0,
                LOOKUP_CONTAINS,
                2,
            ),
        ],
    ] {
        assert_eq!(run_app_dag(&ops, TY_BOOL_ID, TAINT_PUBLIC), invalid);
    }

    let result = TY_ACCOUNT | NULLABLE_TYPE_BIT;
    let records = load(TY_LIST_ACCOUNT);
    let string = constant(TY_STRING_ID);
    assert_eq!(
        run_app_dag(
            &[records, string, lookup(result, 0)],
            result,
            TAINT_CONTAINS_SECRET
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(&[records, string, lookup(result, 0)], result, TAINT_PUBLIC),
        invalid
    );
    for (key, field) in [(load(TY_SEC_STRING), 1), (string, 2), (string, 4)] {
        assert_eq!(
            run_app_dag(
                &[records, key, lookup(result, field)],
                result,
                TAINT_CONTAINS_SECRET
            ),
            invalid
        );
    }
}

#[test]
fn env_shortcut_slot_is_bool_and_ends_the_host_table() {
    let field = AuthoringSchema::query_field(QueryRoot::Env, "shortcut_uses_command").unwrap();
    assert_eq!((field.slot, field.type_id), (8, TY_BOOL_ID));
    let load = |slot| enc_op(OP_LOAD_TOKEN, false, false, false, TY_BOOL_ID, 1, slot, 0);
    assert_eq!(run_app_dag(&[load(8)], TY_BOOL_ID, TAINT_PUBLIC), Ok(()));
    assert_eq!(
        verify_mod_override(&[load(8)], TY_BOOL_ID),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );
    for slot in [7, 9, u16::MAX] {
        assert_eq!(
            run_app_dag(&[load(slot)], TY_BOOL_ID, TAINT_PUBLIC),
            Err(LoadError::InvalidExprDagTopology)
        );
    }
}

#[test]
fn scroll_queries_accept_only_two_immediate_axes_in_an_app_component() {
    for (opcode, ty) in [
        (OP_LOAD_SCROLL_PROGRESS, TY_RATIO_ID),
        (OP_LOAD_SCROLL_CAN_SCROLL, TY_BOOL_ID),
    ] {
        let load = |axis| enc_op(opcode, false, false, false, ty, axis, 0, 0);
        for axis in [0, 1] {
            assert_eq!(run_app_dag(&[load(axis)], ty, TAINT_PUBLIC), Ok(()));
        }
        for op in [
            load(2),
            load(u16::MAX),
            {
                let mut op = load(0);
                op[1] |= 1;
                op
            },
            {
                let mut op = load(1);
                op[4] = 1;
                op
            },
            {
                let mut op = load(0);
                op[6] = 1;
                op
            },
        ] {
            assert_eq!(
                run_app_dag(&[op], ty, TAINT_PUBLIC),
                Err(LoadError::InvalidExprDagTopology)
            );
        }
        assert_eq!(
            run_app_dag(&[load(0)], TY_LENGTH_ID, TAINT_PUBLIC),
            Err(LoadError::InvalidExprDagTopology)
        );
        assert!(
            verify_single_flat_expr_dag(
                &load(0),
                DagVerification {
                    role: BundleRole::Mod,
                    owner_kind: DagOwnerKind::ModOverride,
                    allow_mod_hdr_headroom: false,
                    expected_result_ty_id: ty,
                    expected_result_taint: TAINT_PUBLIC,
                },
                &FixtureTypes,
                fixture_source_ty,
                |_, _, _, _| None,
            )
            .is_err()
        );
    }
}

#[test]
fn rich_span_requires_base_register_and_zeroed_unused_operands() {
    let mut ops = [
        enc_op(
            OP_LOAD_EXTERN,
            false,
            false,
            false,
            TY_STRING_ID,
            TY_STRING_ID,
            0,
            0,
        ),
        enc_op(
            OP_LOAD_EXTERN,
            false,
            false,
            false,
            TY_COLOR_ID,
            TY_COLOR_ID,
            0,
            0,
        ),
        enc_op(
            OP_LOAD_EXTERN,
            false,
            false,
            false,
            TY_INT_ID,
            TY_INT_ID,
            0,
            0,
        ),
        [0; 8],
    ];
    for (a, b, c, arg_b, arg_c, expected) in [
        (true, false, false, 0, 0, Ok(())),
        (true, true, false, 1, 0, Ok(())),
        (true, false, true, 0, 2, Ok(())),
        (true, true, true, 1, 2, Ok(())),
        (
            true,
            false,
            false,
            1,
            0,
            Err(LoadError::InvalidExprDagTopology),
        ),
        (
            true,
            true,
            false,
            1,
            2,
            Err(LoadError::InvalidExprDagTopology),
        ),
        (
            true,
            false,
            true,
            1,
            2,
            Err(LoadError::InvalidExprDagTopology),
        ),
        (
            false,
            false,
            false,
            0,
            0,
            Err(LoadError::InvalidExprDagTopology),
        ),
    ] {
        ops[3] = enc_op(OP_RICH_SPAN, a, b, c, TY_RICH_SPAN_ID, 0, arg_b, arg_c);
        assert_eq!(run_app_dag(&ops, TY_RICH_SPAN_ID, TAINT_PUBLIC), expected);
    }
}

#[test]
fn scalar_modes_are_checked_by_the_standalone_verifier() {
    let check = |opcode, inputs: &[u16], [b, c]: [u16; 2], result| {
        // Start the operands at register 1 so the third register is numbered 3.
        let mut ops = vec![enc_op(
            OP_LOAD_EXTERN,
            false,
            false,
            false,
            TY_BOOL_ID,
            TY_BOOL_ID,
            0,
            0,
        )];
        ops.extend(
            inputs
                .iter()
                .map(|&ty| enc_op(OP_LOAD_EXTERN, false, false, false, ty, ty, 0, 0)),
        );
        ops.push(enc_op(
            opcode,
            true,
            inputs.len() >= 2,
            inputs.len() == 3,
            result,
            1,
            b,
            c,
        ));
        run_app_dag(&ops, result, TAINT_PUBLIC)
    };
    let invalid = Err(LoadError::InvalidExprDagTopology);
    for (opcode, inputs, args, result, expected) in [
        (
            OP_PURE_ARITH,
            &[TY_INT_ID, TY_INT_ID][..],
            [2, ARITH_ADD],
            TY_INT_ID,
            Ok(()),
        ),
        (
            OP_PURE_ARITH,
            &[TY_INT_ID, TY_INT_ID],
            [2, ARITH_ADD],
            TY_U64_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [0, ARITH_NEG],
            TY_NUMBER_ID,
            Ok(()),
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [1, ARITH_NEG],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [0, ARITH_ADD],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_BOOL_ID, TY_BOOL_ID],
            [2, 11],
            TY_BOOL_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_BOOL_ID, TY_BOOL_ID],
            [2, 12],
            TY_BOOL_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [0, ARITH_SIZE_MODE_BASE + SIZE_FR],
            TY_SIZE_SPEC_ID,
            Ok(()),
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [0, 43],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_INT_ID],
            [0, ARITH_SQRT],
            TY_NUMBER_ID,
            Ok(()),
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID, TY_RATIO_ID],
            [2, ARITH_HYPOT],
            TY_NUMBER_ID,
            Ok(()),
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [1, ARITH_SQRT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID, TY_NUMBER_ID],
            [2, ARITH_SQRT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID | NULLABLE_TYPE_BIT],
            [0, ARITH_SQRT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID | NULLABLE_TYPE_BIT, TY_NUMBER_ID],
            [2, ARITH_HYPOT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID, TY_NUMBER_ID | NULLABLE_TYPE_BIT],
            [2, ARITH_HYPOT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_ANGLE_ID],
            [0, ARITH_SQRT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [0, ARITH_HYPOT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID, TY_LENGTH_ID],
            [2, ARITH_HYPOT],
            TY_NUMBER_ID,
            invalid,
        ),
        (
            OP_PURE_ARITH,
            &[TY_NUMBER_ID],
            [0, ARITH_SIZE_MODE_END + 1],
            TY_SIZE_SPEC_ID,
            invalid,
        ),
        (
            OP_PURE_CLAMP,
            &[TY_INT_ID, TY_INT_ID, TY_INT_ID],
            [2, 3],
            TY_INT_ID,
            Ok(()),
        ),
        (
            OP_PURE_CLAMP,
            &[TY_INT_ID, TY_INT_ID],
            [2, ARITH_ADD],
            TY_INT_ID,
            invalid,
        ),
        (
            OP_PURE_COLOR_OP,
            &[TY_COLOR_ID, TY_COLOR_ID, TY_RATIO_ID],
            [2, 3],
            TY_COLOR_ID,
            Ok(()),
        ),
        (
            OP_PURE_COLOR_OP,
            &[TY_NUMBER_ID, TY_NUMBER_ID, TY_ANGLE_ID],
            [2, 3],
            TY_COLOR_ID,
            Ok(()),
        ),
        (
            OP_PURE_COLOR_OP,
            &[TY_COLOR_ID, TY_COLOR_ID],
            [2, COLOR_MIX],
            TY_COLOR_ID,
            invalid,
        ),
        (
            OP_BUILD_GRADIENT,
            &[TY_GRADIENT_STOPS, TY_ANGLE_ID, TY_CENTER],
            [2, 3],
            TY_GRADIENT_ID,
            Ok(()),
        ),
        (
            OP_BUILD_GRADIENT,
            &[TY_GRADIENT_STOPS, TY_ANGLE_ID, TY_BOOL_ID],
            [2, 3],
            TY_GRADIENT_ID,
            invalid,
        ),
        (
            OP_BUILD_GRADIENT,
            &[TY_GRADIENT_STOPS],
            [0, GRADIENT_RADIAL],
            TY_GRADIENT_ID,
            Ok(()),
        ),
        (
            OP_BUILD_GRADIENT,
            &[TY_GRADIENT_STOPS],
            [0, 3],
            TY_GRADIENT_ID,
            invalid,
        ),
        (
            OP_CONSTRUCT_SIZE,
            &[TY_INT_ID, TY_TRACK_SIZE_ID],
            [2, SIZE_REPEAT],
            TY_TRACK_SIZE_ID,
            Ok(()),
        ),
        (
            OP_CONSTRUCT_SIZE,
            &[TY_INT_ID, TY_SIZE_SPEC_ID],
            [2, SIZE_REPEAT],
            TY_TRACK_SIZE_ID,
            invalid,
        ),
    ] {
        assert_eq!(
            check(opcode, inputs, args, result),
            expected,
            "{opcode:#04x}, {inputs:?}, {args:?}, {result}"
        );
    }
}

#[test]
fn p0_1_secret_field_projection_and_optional_chain() {
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_POINT,
                    TY_SEC_POINT,
                    0,
                    0
                ),
                enc_op(
                    OP_FIELD_OR_TUPLE_GET,
                    true,
                    false,
                    false,
                    TY_SEC_NUMBER,
                    0,
                    0,
                    TY_SEC_NUMBER
                ),
            ],
            TY_SEC_NUMBER,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_OPT_POINT,
                    TY_SEC_OPT_POINT,
                    0,
                    0
                ),
                enc_op(
                    OP_FIELD_OR_TUPLE_GET,
                    true,
                    false,
                    false,
                    TY_SEC_OPT_NUMBER,
                    0,
                    0,
                    TY_SEC_OPT_NUMBER
                ),
            ],
            TY_SEC_OPT_NUMBER,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_ACCOUNT,
                    TY_SEC_ACCOUNT,
                    0,
                    0
                ),
                enc_op(
                    OP_FIELD_OR_TUPLE_GET,
                    true,
                    false,
                    false,
                    TY_SEC_STRING,
                    0,
                    1,
                    TY_SEC_STRING
                ),
            ],
            TY_SEC_STRING,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_ACCOUNT,
                    TY_SEC_ACCOUNT,
                    0,
                    0
                ),
                enc_op(
                    OP_FIELD_OR_TUPLE_GET,
                    true,
                    false,
                    false,
                    TY_SEC_OPT_STRING,
                    0,
                    3,
                    TY_SEC_OPT_STRING
                ),
            ],
            TY_SEC_OPT_STRING,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_OPT_ACCOUNT,
                    TY_SEC_OPT_ACCOUNT,
                    0,
                    0
                ),
                enc_op(
                    OP_FIELD_OR_TUPLE_GET,
                    true,
                    false,
                    false,
                    TY_SEC_OPT_STRING,
                    0,
                    3,
                    TY_SEC_OPT_STRING
                ),
            ],
            TY_SEC_OPT_STRING,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_POINT,
                    TY_SEC_POINT,
                    0,
                    0
                ),
                enc_op(
                    OP_FIELD_OR_TUPLE_GET,
                    true,
                    false,
                    false,
                    TY_NUMBER_ID,
                    0,
                    0,
                    0
                ),
            ],
            TY_NUMBER_ID,
            TAINT_PUBLIC,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_OPT_POINT,
                    TY_SEC_OPT_POINT,
                    0,
                    0
                ),
                enc_op(
                    OP_FIELD_OR_TUPLE_GET,
                    true,
                    false,
                    false,
                    TY_SEC_NUMBER,
                    0,
                    0,
                    TY_SEC_NUMBER
                ),
            ],
            TY_SEC_NUMBER,
            TAINT_OUTER_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
}

#[test]
fn p0_1_op_wrap_secret_coalesce_and_monadic_lift() {
    let opt_sec_str = TY_SEC_STRING | NULLABLE_TYPE_BIT;
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    opt_sec_str,
                    opt_sec_str,
                    0,
                    0
                ),
                enc_op(OP_IS_NULL, true, false, false, TY_BOOL_ID, 0, 0, 0),
                enc_op(OP_BRANCH_FALSE, true, false, false, 0, 1, 2, 1),
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_STRING_ID,
                    TY_STRING_ID,
                    0,
                    0
                ),
                enc_op(
                    OP_WRAP_SECRET,
                    true,
                    false,
                    false,
                    TY_SEC_STRING,
                    3,
                    TY_SEC_STRING,
                    0
                ),
                enc_op(OP_UNWRAP_OPT, true, false, false, TY_SEC_STRING, 0, 0, 0),
                enc_op(OP_PHI_MERGE, true, true, false, TY_SEC_STRING, 4, 5, 2),
            ],
            TY_SEC_STRING,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    let opt_sec_num = TY_SEC_NUMBER | NULLABLE_TYPE_BIT;
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    opt_sec_num,
                    opt_sec_num,
                    0,
                    0
                ),
                enc_op(
                    OP_WRAP_SECRET,
                    true,
                    false,
                    false,
                    TY_SEC_OPT_NUMBER,
                    0,
                    TY_SEC_OPT_NUMBER,
                    0
                ),
            ],
            TY_SEC_OPT_NUMBER,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_STRING,
                    TY_SEC_STRING,
                    0,
                    0
                ),
                enc_op(
                    OP_WRAP_SECRET,
                    true,
                    false,
                    false,
                    TY_SEC_STRING,
                    0,
                    TY_SEC_STRING,
                    0
                ),
            ],
            TY_SEC_STRING,
            TAINT_OUTER_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
}

#[test]
fn p0_1_eq_ne_cmp_double_strip_nullable() {
    let opt_sec_int = TY_SEC_INT | NULLABLE_TYPE_BIT;
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    opt_sec_int,
                    opt_sec_int,
                    0,
                    0
                ),
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_INT_ID,
                    TY_INT_ID,
                    0,
                    0
                ),
                enc_op(OP_EQ_NE_CMP, true, true, false, TY_SEC_BOOL, 0, 1, 0),
            ],
            TY_SEC_BOOL,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    opt_sec_int,
                    opt_sec_int,
                    0,
                    0
                ),
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_INT,
                    TY_SEC_INT,
                    0,
                    0
                ),
                enc_op(OP_EQ_NE_CMP, true, true, false, TY_SEC_BOOL, 0, 1, 1),
            ],
            TY_SEC_BOOL,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    let opt_u64 = TY_U64_ID | NULLABLE_TYPE_BIT;
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_U64_ID,
                    TY_U64_ID,
                    0,
                    0
                ),
                enc_op(OP_LOAD_EXTERN, false, false, false, opt_u64, opt_u64, 0, 0),
                enc_op(OP_EQ_NE_CMP, true, true, false, TY_BOOL_ID, 0, 1, 0),
            ],
            TY_BOOL_ID,
            TAINT_PUBLIC,
        ),
        Ok(())
    );
}

#[test]
fn p0_2_make_composite_laundering_blocked_and_scalar_fallback() {
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_STRING_ID,
                    TY_STRING_ID,
                    0,
                    0
                ),
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_STRING,
                    TY_SEC_STRING,
                    0,
                    0
                ),
                enc_op(
                    OP_MAKE_COMPOSITE,
                    false,
                    true,
                    true,
                    TY_ACCOUNT,
                    TY_ACCOUNT,
                    0,
                    1
                ),
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_NULL_LITERAL,
                    TY_NULL_LITERAL,
                    0,
                    0
                ),
                enc_op(OP_MAKE_COMPOSITE, true, true, false, TY_ACCOUNT, 2, 3, 2),
            ],
            TY_ACCOUNT,
            TAINT_CONTAINS_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_STRING,
                    TY_SEC_STRING,
                    0,
                    0
                ),
                enc_op(
                    OP_MAKE_COMPOSITE,
                    false,
                    true,
                    false,
                    TY_ACCOUNT,
                    TY_ACCOUNT,
                    0,
                    0
                ),
            ],
            TY_ACCOUNT,
            TAINT_CONTAINS_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_ACCOUNT,
                    TY_ACCOUNT,
                    0,
                    0
                ),
                enc_op(
                    OP_PURE_ARITH,
                    true,
                    false,
                    false,
                    TY_ACCOUNT,
                    0,
                    0,
                    ARITH_NEG
                ),
            ],
            TY_ACCOUNT,
            TAINT_CONTAINS_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
}

#[test]
fn p0_2_type_table_acyclicity_and_fixed_point_taint() {
    let scene_headers = [
        NominalTypeHeader {
            kind: NominalTypeKind::List,
            declared_taint: TAINT_PUBLIC,
            child_offset: 0,
            child_count: 1,
        },
        NominalTypeHeader {
            kind: NominalTypeKind::Struct,
            declared_taint: TAINT_PUBLIC,
            child_offset: 1,
            child_count: 2,
        },
    ];
    let scene_children = [33, TY_U64_ID, 32];
    assert_eq!(
        verify_type_table(&scene_headers, &scene_children, BundleRole::App),
        Ok(())
    );
    assert_eq!(
        verify_type_table(&scene_headers, &scene_children, BundleRole::Mod),
        Ok(())
    );

    let sec_headers = [
        NominalTypeHeader {
            kind: NominalTypeKind::SecretWrap,
            declared_taint: TAINT_OUTER_SECRET,
            child_offset: 0,
            child_count: 1,
        },
        NominalTypeHeader {
            kind: NominalTypeKind::List,
            declared_taint: TAINT_CONTAINS_SECRET,
            child_offset: 1,
            child_count: 1,
        },
        NominalTypeHeader {
            kind: NominalTypeKind::Struct,
            declared_taint: TAINT_CONTAINS_SECRET,
            child_offset: 2,
            child_count: 2,
        },
    ];
    let sec_children = [TY_STRING_ID, 34, 32, 33];
    assert_eq!(
        verify_type_table(&sec_headers, &sec_children, BundleRole::App),
        Ok(())
    );
    assert_eq!(
        verify_type_table(&sec_headers, &sec_children, BundleRole::Mod),
        Err(LoadError::ModForbiddenBinarySection)
    );

    // Value-type cycle rejected
    let cycle_headers = [
        NominalTypeHeader {
            kind: NominalTypeKind::Struct,
            declared_taint: TAINT_PUBLIC,
            child_offset: 0,
            child_count: 1,
        },
        NominalTypeHeader {
            kind: NominalTypeKind::Struct,
            declared_taint: TAINT_PUBLIC,
            child_offset: 1,
            child_count: 1,
        },
    ];
    assert_eq!(
        verify_type_table(&cycle_headers, &[33, 32], BundleRole::App),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    // Nested Secret<Secret<String>> rejected (E506)
    let nested_sec_headers = [
        NominalTypeHeader {
            kind: NominalTypeKind::SecretWrap,
            declared_taint: TAINT_OUTER_SECRET,
            child_offset: 0,
            child_count: 1,
        },
        NominalTypeHeader {
            kind: NominalTypeKind::SecretWrap,
            declared_taint: TAINT_OUTER_SECRET,
            child_offset: 1,
            child_count: 1,
        },
    ];
    assert_eq!(
        verify_type_table(&nested_sec_headers, &[TY_STRING_ID, 32], BundleRole::App),
        Err(LoadError::InvalidHeaderOrDigest)
    );
}

#[test]
fn p0_3_builtin_type_ids_rich_text_chained_and_op_format() {
    for id in 0..BUILTIN_TYPE_LIMIT {
        if id == TY_NULL_BASE_ID {
            assert_eq!(taint_of_type_id(id, &fixture_nominal_taint), None);
            assert_eq!(
                taint_of_type_id(id | NULLABLE_TYPE_BIT, &fixture_nominal_taint),
                Some(TAINT_PUBLIC)
            );
        } else {
            assert_eq!(
                taint_of_type_id(id, &fixture_nominal_taint),
                Some(TAINT_PUBLIC)
            );
            assert!(builtin_coarse_ty(id).is_some());
        }
    }
    for id in BUILTIN_TYPE_LIMIT..FIRST_NOMINAL_TYPE_ID {
        assert_eq!(taint_of_type_id(id, &fixture_nominal_taint), None);
    }

    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_STRING_ID,
                    TY_STRING_ID,
                    0,
                    0
                ),
                enc_op(OP_RICH_SPAN, true, false, false, TY_RICH_SPAN_ID, 0, 0, 0),
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_STRING,
                    TY_SEC_STRING,
                    0,
                    0
                ),
                enc_op(OP_RICH_SPAN, true, false, false, TY_SEC_RICH_SPAN, 2, 0, 0),
                enc_op(
                    OP_BUILD_RICH_TEXT,
                    false,
                    true,
                    true,
                    TY_SEC_RICH_TEXT,
                    0,
                    1,
                    3
                ),
                enc_op(
                    OP_BUILD_RICH_TEXT,
                    true,
                    true,
                    false,
                    TY_SEC_RICH_TEXT,
                    4,
                    1,
                    0
                ),
            ],
            TY_SEC_RICH_TEXT,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_STRING_ID,
                    TY_STRING_ID,
                    0,
                    0
                ),
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_NUMBER,
                    TY_SEC_NUMBER,
                    0,
                    0
                ),
                enc_op(
                    OP_FORMAT,
                    true,
                    true,
                    false,
                    TY_SEC_STRING,
                    0,
                    1,
                    FMT_PRECISION_FLAG | 2
                ),
            ],
            TY_SEC_STRING,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_INT_ID,
                    TY_INT_ID,
                    0,
                    0
                ),
                enc_op(
                    OP_FORMAT,
                    false,
                    true,
                    false,
                    TY_STRING_ID,
                    0,
                    0,
                    FMT_PRECISION_FLAG | 2
                ),
            ],
            TY_STRING_ID,
            TAINT_PUBLIC,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
}

#[test]
fn abi_f1_enum_cross_variant_laundering_blocked_and_u16_variant() {
    assert_eq!(
        run_app_dag(
            &[enc_op(
                OP_MAKE_COMPOSITE,
                false,
                false,
                false,
                TY_AUTH_EVENT,
                TY_AUTH_EVENT,
                300,
                0
            )],
            TY_AUTH_EVENT,
            TAINT_CONTAINS_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_STRING,
                    TY_SEC_STRING,
                    0,
                    0
                ),
                enc_op(
                    OP_MAKE_COMPOSITE,
                    false,
                    true,
                    false,
                    TY_AUTH_EVENT,
                    TY_AUTH_EVENT,
                    0,
                    1
                ),
            ],
            TY_AUTH_EVENT,
            TAINT_CONTAINS_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_STRING_ID,
                    TY_STRING_ID,
                    0,
                    0
                ),
                enc_op(
                    OP_MAKE_COMPOSITE,
                    false,
                    true,
                    false,
                    TY_AUTH_EVENT,
                    TY_AUTH_EVENT,
                    0,
                    301
                ),
            ],
            TY_AUTH_EVENT,
            TAINT_CONTAINS_SECRET,
        ),
        Ok(())
    );

    // Cross-variant Form 4 chained write attack on Enum -> blocked!
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_STRING,
                    TY_SEC_STRING,
                    0,
                    0
                ),
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_STRING_ID,
                    TY_STRING_ID,
                    0,
                    0
                ),
                enc_op(
                    OP_MAKE_COMPOSITE,
                    false,
                    true,
                    false,
                    TY_AUTH_EVENT,
                    TY_AUTH_EVENT,
                    1,
                    0
                ),
                enc_op(OP_MAKE_COMPOSITE, true, true, false, TY_AUTH_EVENT, 2, 0, 1),
                enc_op(
                    OP_VARIANT_PAYLOAD_GET,
                    true,
                    false,
                    false,
                    TY_STRING_ID,
                    3,
                    0,
                    0
                ),
            ],
            TY_STRING_ID,
            TAINT_PUBLIC,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );

    // Form 3 forbidden on Enum
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_CONST_SCALAR,
                    false,
                    false,
                    false,
                    TY_STRING_ID,
                    TY_STRING_ID,
                    0,
                    0
                ),
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_STRING,
                    TY_SEC_STRING,
                    0,
                    0
                ),
                enc_op(
                    OP_MAKE_COMPOSITE,
                    false,
                    true,
                    true,
                    TY_AUTH_EVENT,
                    TY_AUTH_EVENT,
                    0,
                    1
                ),
            ],
            TY_AUTH_EVENT,
            TAINT_CONTAINS_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );

    // Form 1 non-zero arg_b forbidden on Struct
    assert_eq!(
        run_app_dag(
            &[enc_op(
                OP_MAKE_COMPOSITE,
                false,
                false,
                false,
                TY_POINT,
                TY_POINT,
                1,
                0
            )],
            TY_POINT,
            TAINT_PUBLIC,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
}

#[test]
fn abi_f2_secret_inner_nullable_blocked_in_arith_and_list_len() {
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_NUMBER,
                    TY_SEC_NUMBER,
                    0,
                    0
                ),
                enc_op(
                    OP_PURE_ARITH,
                    true,
                    false,
                    false,
                    TY_SEC_NUMBER,
                    0,
                    0,
                    ARITH_NEG
                ),
            ],
            TY_SEC_NUMBER,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_LIST_INT,
                    TY_SEC_LIST_INT,
                    0,
                    0
                ),
                enc_op(OP_LIST_LEN, true, false, false, TY_SEC_INT, 0, 0, 0),
            ],
            TY_SEC_INT,
            TAINT_OUTER_SECRET,
        ),
        Ok(())
    );

    // Secret<Number?> in OP_PURE_ARITH -> blocked!
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_OPT_NUMBER,
                    TY_SEC_OPT_NUMBER,
                    0,
                    0
                ),
                enc_op(
                    OP_PURE_ARITH,
                    true,
                    false,
                    false,
                    TY_SEC_NUMBER,
                    0,
                    0,
                    ARITH_NEG
                ),
            ],
            TY_SEC_NUMBER,
            TAINT_OUTER_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );

    // Secret<List<Int>?> in OP_LIST_LEN -> blocked!
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_OPT_LIST_INT,
                    TY_SEC_OPT_LIST_INT,
                    0,
                    0
                ),
                enc_op(OP_LIST_LEN, true, false, false, TY_SEC_INT, 0, 0, 0),
            ],
            TY_SEC_INT,
            TAINT_OUTER_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );

    // Secret<List<RichSpan>?> in OP_BUILD_RICH_TEXT -> blocked!
    assert_eq!(
        run_app_dag(
            &[
                enc_op(
                    OP_LOAD_EXTERN,
                    false,
                    false,
                    false,
                    TY_SEC_OPT_LIST_RICH_SPAN,
                    TY_SEC_OPT_LIST_RICH_SPAN,
                    0,
                    0
                ),
                enc_op(
                    OP_BUILD_RICH_TEXT,
                    true,
                    false,
                    false,
                    TY_SEC_RICH_TEXT,
                    0,
                    0,
                    0
                ),
            ],
            TY_SEC_RICH_TEXT,
            TAINT_OUTER_SECRET,
        ),
        Err(LoadError::InvalidExprDagTopology)
    );
}

#[test]
fn abi_f3_f4_motion_reloc_imported_enum_and_app_zero_semver() {
    assert_eq!(
        verify_mod_motion_timing(0.0, 0.0, f32::MAX, false, false, false),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );
    assert_eq!(
        verify_mod_motion_timing(0.0, 0.0, 2.0, false, false, false),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );
    assert_eq!(
        verify_mod_motion_timing(10.0, 0.0, 200.0, false, false, false),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );
    assert_eq!(
        verify_mod_motion_timing(0.0, 0.0, 1.0, false, false, false),
        Ok(())
    );

    let reloc = PoolRelocationBase {
        type_base: 100,
        ..PoolRelocationBase::default()
    };
    assert_eq!(
        relocate_type_id(32 | NULLABLE_TYPE_BIT, 5, &reloc),
        Ok(132 | NULLABLE_TYPE_BIT)
    );

    let local_hash_fn = |id: u16| {
        if id == TY_AUTH_EVENT {
            Some(0xDEAD_BEEF)
        } else {
            None
        }
    };
    let imp_enum = ImportedTokenSlotDesc {
        slot_path_hash: 1,
        type_abi_hash: 0xDEAD_BEEF,
        local_slot: 0,
        expected_type_tag: SLOT_TYPE_TAG_DISCRETE_ENUM,
        flags: 0,
        local_type_id: TY_AUTH_EVENT,
        reserved: 0,
    };
    assert_eq!(
        verify_imported_token_slot(
            imp_enum,
            SLOT_TYPE_TAG_DISCRETE_ENUM,
            0xDEAD_BEEF,
            local_hash_fn
        ),
        Ok(())
    );
    assert_eq!(
        verify_imported_token_slot(
            imp_enum,
            SLOT_TYPE_TAG_DISCRETE_ENUM,
            0xCAFE_BABE,
            local_hash_fn
        ),
        Err(LoadError::TokenAbiMismatch)
    );
    let mut bad_local = imp_enum;
    bad_local.local_type_id = TY_POINT;
    assert_eq!(
        verify_imported_token_slot(
            bad_local,
            SLOT_TYPE_TAG_DISCRETE_ENUM,
            0xDEAD_BEEF,
            local_hash_fn
        ),
        Err(LoadError::TokenAbiMismatch)
    );

    let imp_color = ImportedTokenSlotDesc {
        slot_path_hash: 2,
        type_abi_hash: 0,
        local_slot: 1,
        expected_type_tag: 7,
        flags: 0,
        local_type_id: TY_COLOR_ID,
        reserved: 0,
    };
    assert_eq!(
        verify_imported_token_slot(imp_color, 7, 0, local_hash_fn),
        Ok(())
    );
    let mut bad_reserved = imp_color;
    bad_reserved.reserved = 1;
    assert_eq!(
        verify_imported_token_slot(bad_reserved, 7, 0, local_hash_fn),
        Err(LoadError::TokenAbiMismatch)
    );

    let mut app_sec = [0u8; STATIC_ADMISSION_LEN];
    app_sec[24..26].copy_from_slice(&1u16.to_le_bytes());
    assert!(StaticAdmissionSummary::decode_48b(&app_sec, BundleRole::App).is_ok());

    let mut dirty_app = app_sec;
    dirty_app[30..32].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        StaticAdmissionSummary::decode_48b(&dirty_app, BundleRole::App),
        Err(LoadError::InvalidHeaderOrDigest)
    );
    let mut dirty_app2 = app_sec;
    dirty_app2[36..38].copy_from_slice(&2u16.to_le_bytes());
    assert_eq!(
        StaticAdmissionSummary::decode_48b(&dirty_app2, BundleRole::App),
        Err(LoadError::InvalidHeaderOrDigest)
    );

    let mut mod_sec = app_sec;
    mod_sec[30..32].copy_from_slice(&1u16.to_le_bytes());
    mod_sec[36..38].copy_from_slice(&2u16.to_le_bytes());
    mod_sec[42..44].copy_from_slice(&1u16.to_le_bytes());
    assert!(StaticAdmissionSummary::decode_48b(&mod_sec, BundleRole::Mod).is_ok());
}

#[test]
fn security_and_budget_helpers_are_monotonic() {
    // Tightening motion bounds (increasing duration, delay, iterations, or switching to exit phase) never flips Err -> Ok.
    let dur_grid = [0.0f32, 50.0, 250.0, 600.0, 2001.0];
    let iter_grid = [0.0f32, 1.0, 4.0, 16.0, 17.0];
    for &d in &dur_grid {
        for &i in &iter_grid {
            let enter = verify_mod_motion_timing(d, 0.0, i, false, false, false);
            let exit = verify_mod_motion_timing(d, 0.0, i, true, false, false);
            if exit.is_ok() {
                assert!(
                    enter.is_ok(),
                    "exit cap must be <= enter cap for d={d}, i={i}"
                );
            }
            if enter.is_err() {
                assert!(
                    verify_mod_motion_timing(d + 10.0, 0.0, i, false, false, false).is_err()
                        || (d == 0.0 && i > 1.0 && i <= 16.0),
                    "increasing duration from non-zero rejected timing must stay rejected"
                );
            }
        }
    }

    // Tightening MountProfile quotas never flips Err -> Ok.
    let loose = MountProfile::default();
    let tight = loose.with(|profile| {
        profile.max_mod_offscreen_layers = 2;
        profile.max_mod_blur_radius_dp = 16.0;
        profile.max_mod_dynamic_ink_slots = 16;
        profile.max_mod_texture_atlas_bytes = 4 * 1024 * 1024;
    });
    let already = StaticAdmissionSummary::default();
    let derived = StaticAdmissionSummary {
        offscreen_layers: 1,
        max_blur_radius_dp: 12.0,
        dynamic_ink_slots: 8,
        texture_atlas_bytes: 1024 * 1024,
        has_target_range: true,
        target_min_semver: [1, 0, 0],
        target_max_excl_semver: [2, 0, 0],
        ..StaticAdmissionSummary::default()
    };
    for layers in [1u16, 2, 3, 5] {
        for blur in [12.0f32, 16.0, 32.0, 65.0] {
            let mut declared = derived;
            declared.offscreen_layers = layers;
            declared.max_blur_radius_dp = blur;
            let res_loose =
                check_mod_admission_and_semver([1, 2, 0], &already, &declared, &derived, &loose);
            let res_tight =
                check_mod_admission_and_semver([1, 2, 0], &already, &declared, &derived, &tight);
            if res_tight.is_ok() {
                assert!(res_loose.is_ok());
            }
        }
    }

    // NaN MountProfile blur cap fails closed.
    let nan_profile = loose.with(|profile| profile.max_mod_blur_radius_dp = f32::NAN);
    assert_eq!(
        check_mod_admission_and_semver([1, 2, 0], &already, &derived, &derived, &nan_profile),
        Err(LoadError::ModPolicyOrBoundsViolation)
    );

    // Tightening static RGBA HDR permission never flips Err -> Ok.
    for rgba in [
        [0.5, 0.5, 0.5, 1.0],
        [2.0, 0.5, 0.5, 1.0],
        [-0.1, 0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0, 1.1],
        [f32::NAN, 0.0, 0.0, 1.0],
    ] {
        let sdr = verify_static_rgba_slot(rgba, BundleRole::Mod, false);
        let hdr = verify_static_rgba_slot(rgba, BundleRole::Mod, true);
        if sdr.is_ok() {
            assert!(hdr.is_ok());
        }
    }
}

#[test]
fn keyed_table_verifies_layout_taint_and_unit_variants() {
    use NominalTypeKind::*;
    let header = |kind, declared_taint, child_offset, child_count| NominalTypeHeader {
        kind,
        declared_taint,
        child_offset,
        child_count,
    };
    let table = header(KeyedTable, TAINT_PUBLIC, 0, 2);
    for key in [TY_U64_ID, TY_INT_ID, TY_STRING_ID] {
        verify_type_table(&[table], &[key, TY_STRING_ID], BundleRole::Mod).unwrap();
    }
    for key in [
        TY_NUMBER_ID,
        TY_BOOL_ID,
        TY_INT_ID | NULLABLE_TYPE_BIT,
        32,
        33,
    ] {
        assert!(verify_type_table(&[table], &[key, TY_STRING_ID], BundleRole::App).is_err());
    }
    assert!(
        verify_type_table(
            &[table, header(Tuple, 0, 2, 1)],
            &[TY_INT_ID, 33, TY_INT_ID],
            BundleRole::App
        )
        .is_err()
    );
    let en = [header(Enum, 0, 0, 1), header(KeyedTable, 0, 1, 2)];
    let children = [TY_BOOL_ID, 32, TY_INT_ID];
    verify_type_table_with_units(&en, &children, BundleRole::App, |i, j| (i, j) == (0, 0)).unwrap();
    assert!(verify_type_table_with_units(&en, &children, BundleRole::App, |_, _| false).is_err());
    let secret = [
        header(SecretWrap, TAINT_OUTER_SECRET, 0, 1),
        header(KeyedTable, TAINT_CONTAINS_SECRET, 1, 2),
    ];
    let children = [TY_STRING_ID, TY_U64_ID, 32];
    verify_type_table(&secret, &children, BundleRole::App).unwrap();
    assert_eq!(
        verify_type_table(&secret, &children, BundleRole::Mod),
        Err(LoadError::ModForbiddenBinarySection)
    );
    assert!(verify_type_table(&secret, &[TY_STRING_ID, 32, TY_U64_ID], BundleRole::App).is_err());
    assert!(verify_type_table(&[secret[0], en[1]], &children, BundleRole::App).is_err());
}

#[test]
fn keyed_lookup_is_pure_and_requires_exact_operands() {
    let constant = |ty| enc_op(OP_CONST_SCALAR, false, false, false, ty, ty, 0, 0);
    let result = TY_STRING_ID | NULLABLE_TYPE_BIT;
    for (role, owner_kind) in [
        (BundleRole::Mod, DagOwnerKind::ModOverride),
        (BundleRole::Mod, DagOwnerKind::ModSkin),
        (BundleRole::App, DagOwnerKind::AppSkin),
        (BundleRole::App, DagOwnerKind::AppComponent),
    ] {
        for table in [TY_TABLE, TY_TABLE | NULLABLE_TYPE_BIT] {
            for (key, out, b, valid) in [
                (TY_U64_ID, result, 0, true),
                (TY_INT_ID, result, 0, false),
                (TY_U64_ID, TY_STRING_ID, 0, false),
                (TY_U64_ID, TY_BOOL_ID | NULLABLE_TYPE_BIT, 0, false),
                (TY_U64_ID, result, 1, false),
            ] {
                let ops = [
                    constant(table),
                    constant(key),
                    enc_op(OP_KEYED_LOOKUP, true, false, true, out, 0, b, 1),
                ];
                let actual = verify_single_flat_expr_dag(
                    ops.as_flattened(),
                    DagVerification {
                        role,
                        owner_kind,
                        allow_mod_hdr_headroom: false,
                        expected_result_ty_id: out,
                        expected_result_taint: TAINT_PUBLIC,
                    },
                    &FixtureTypes,
                    fixture_source_ty,
                    |_, _, _, _| None,
                );
                assert_eq!(actual.is_ok(), valid, "{actual:?}");
            }
        }
    }
}
