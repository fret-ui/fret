//! Frozen ABI v1 preorder records shared by TemplateRom, SkinAndKeyframe, and ModOverrides.

use crate::{LoadError, SafeBytes};

macro_rules! rom_record_tags {
    ($($tag:ident = $number:literal),+ $(,)?) => {
        /// The 16-bit tag at the start of a structural ROM record.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum RomRecordTag {
            $($tag = $number,)+
        }

        impl RomRecordTag {
            pub const fn from_u16(raw: u16) -> Option<Self> {
                match raw {
                    $($number => Some(Self::$tag),)+
                    _ => None,
                }
            }

            pub const fn to_le_bytes(self) -> [u8; 2] {
                (self as u16).to_le_bytes()
            }
        }

        #[cfg(test)]
        #[test]
        fn record_tags_round_trip() {
            $(assert_eq!(RomRecordTag::from_u16(u16::from_le_bytes(
                RomRecordTag::$tag.to_le_bytes(),
            )), Some(RomRecordTag::$tag));)+
        }
    };
}

rom_record_tags! {
    TypeParams = 85,
    TypeArgs = 86,
    ConstDecl = 88,
    ContextDecl = 89,
    PureBlock = 93,
    Extern = 101,
    State = 103,
    Computed = 104,
    Let = 105,
    PureAlias = 106,
    LetPattern = 107,
    LocalBind = 108,
    PayloadDecl = 109,
    PayloadField = 110,
    Skin = 111,
    SkinParam = 112,
    SkinBody = 113,
    SkinSpread = 114,
    SkinLeafBody = 115,
    PartSkin = 116,
    Property = 117,
    ModPartBody = 121,
    WhenBlock = 122,
    Keyframes = 123,
    Frame = 124,
    Choreo = 125,
    Edge = 126,
    EdgeStates = 127,
    EdgeState = 128,
    Handoff = 129,
    MotionCue = 130,
    MotionTarget = 131,
    Track = 132,
    TrackField = 133,
    TrackOffset = 134,
    Keymap = 135,
    Component = 136,
    CompParams = 137,
    Param = 138,
    WrapsClause = 139,
    ComponentBody = 140,
    Event = 141,
    Out = 142,
    Node = 143,
    Actuals = 145,
    Actual = 146,
    RootSpread = 147,
    Binding = 148,
    Policy = 149,
    Writable = 150,
    PlaceField = 151,
    PlaceIndex = 152,
    ChannelTarget = 153,
    PartSpec = 154,
    NodeBody = 155,
    OverridePart = 156,
    ExportPart = 157,
    FillSlot = 158,
    FillArg = 159,
    CommandContext = 160,
    ContextEntry = 161,
    ContextMask = 162,
    Slot = 163,
    SlotArgs = 164,
    SlotHeadArg = 165,
    Body = 166,
    IfCond = 167,
    IfLet = 168,
    IfNode = 169,
    ElseNode = 170,
    MatchNode = 171,
    NodeArm = 172,
    ForNode = 173,
    ForSource = 174,
    VirtualOpt = 175,
    Provide = 176,
    Consume = 177,
    On = 178,
    EventKey = 179,
    BindField = 180,
    Handler = 181,
    IfHandler = 182,
    ElseHandler = 183,
    MatchHandler = 184,
    HandlerArm = 185,
    SetOp = 186,
    EmitOp = 187,
    Pattern = 188,
    Case = 189,
    TuplePattern = 190,
    DotCase = 191,
    VariantName = 192,
    PatArg = 193,
    Directive = 194,
    DirectiveAttachment = 195,
    DirectivePayload = 196,
    Arg = 210,
}

pub const ROM_OWNER_HEADER_LEN: usize = 12;
pub const ROM_TREE_RECORD_LEN: usize = 20;
pub const ROM_BINDING_LEN: usize = 20;

pub const ROM_NODE_COMPONENT: u16 = 1 << 0;
pub const ROM_NODE_TEXT: u16 = 1 << 1;
pub const ROM_NODE_SECRET: u16 = 1 << 2;
pub const ROM_NODE_CLIP_X: u16 = 1 << 3;
pub const ROM_NODE_CLIP_Y: u16 = 1 << 4;
pub const ROM_NODE_TRUNCATE: u16 = 1 << 5;
pub const ROM_NODE_NEAREST: u16 = 1 << 6;
pub const ROM_NODE_RTL: u16 = 1 << 7;
pub const ROM_NODE_NO_HIT: u16 = 1 << 8;
pub const ROM_NODE_DECORATIVE: u16 = 1 << 9;
pub const ROM_NODE_CONTENTS: u16 = 1 << 10;
pub const ROM_NODE_HIDDEN: u16 = 1 << 11;
/// Fixed text measurement and zero scrollable overflow, including empty text.
pub const ROM_NODE_CONSTANT_GEOMETRY: u16 = 1 << 12;
/// Both baselines come from the primary font's static metrics.
pub const ROM_NODE_STATIC_BASELINE: u16 = 1 << 13;
pub const ROM_NODE_LOCKED_SECRET_TEXT: u16 = ROM_NODE_SECRET
    | ROM_NODE_CLIP_X
    | ROM_NODE_CLIP_Y
    | ROM_NODE_CONSTANT_GEOMETRY
    | ROM_NODE_STATIC_BASELINE;

pub const ROM_FILL_RELAY: u16 = 1 << 0;

pub const ROM_MOTION_EXIT: u16 = 1 << 0;
pub const ROM_MOTION_INFINITE: u16 = 1 << 1;
pub const ROM_MOTION_KEEP: u16 = 1 << 2;
pub const ROM_MOTION_ENTER: u16 = 1 << 3;
pub const ROM_MOTION_FILL_SHIFT: u16 = 4;
pub const ROM_MOTION_DIRECTION_SHIFT: u16 = 6;
pub const ROM_MOTION_TRANSITION: u16 = 1 << 8;
pub const ROM_MOTION_CHOREOGRAPHY: u16 = 1 << 9;
pub const ROM_MOTION_FLAGS: u16 = ROM_MOTION_EXIT
    | ROM_MOTION_INFINITE
    | ROM_MOTION_KEEP
    | ROM_MOTION_ENTER
    | (3 << ROM_MOTION_FILL_SHIFT)
    | (3 << ROM_MOTION_DIRECTION_SHIFT)
    | ROM_MOTION_TRANSITION
    | ROM_MOTION_CHOREOGRAPHY;

const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;

/// Checks section framing and every structural tag before bundle admission.
/// Symbol, binding, and node payload references require the mount's decoded tables.
pub(crate) fn verify_template_rom(mut bytes: &[u8], component_count: u32) -> Result<(), LoadError> {
    let header = take(&mut bytes, 1, 16)?;
    if header.u32_le(0) != Some(component_count) {
        return Err(INVALID);
    }
    for _ in 0..component_count {
        verify_owner_tags(&mut bytes)?;
    }
    take(&mut bytes, header.u32_le(4).ok_or(INVALID)? as usize, 24)?;
    take(&mut bytes, header.u32_le(8).ok_or(INVALID)? as usize, 24)?;
    for _ in 0..header.u32_le(12).ok_or(INVALID)? {
        verify_owner_tags(&mut bytes)?;
    }
    bytes.is_empty().then_some(()).ok_or(INVALID)
}

fn verify_owner_tags(bytes: &mut &[u8]) -> Result<(), LoadError> {
    let owner = take(bytes, 1, ROM_OWNER_HEADER_LEN)?;
    let bindings = owner.u32_le(8).ok_or(INVALID)? as usize;
    let count = take(bytes, 1, 4)?.u32_le(0).ok_or(INVALID)? as usize;
    if count == 0 || count > bytes.len() / ROM_TREE_RECORD_LEN {
        return Err(INVALID);
    }
    for _ in 0..count {
        let header = take(bytes, 1, ROM_TREE_RECORD_LEN)?;
        header
            .u16_le(0)
            .and_then(RomRecordTag::from_u16)
            .ok_or(INVALID)?;
        let refs = usize::from(header.u16_le(2).ok_or(INVALID)?);
        let payload = usize::from(header.u16_le(18).ok_or(INVALID)?);
        take(bytes, refs + payload, 4)?;
    }
    take(bytes, bindings, ROM_BINDING_LEN)?;
    Ok(())
}

fn take<'a>(bytes: &mut &'a [u8], count: usize, width: usize) -> Result<SafeBytes<'a>, LoadError> {
    let (head, tail) = bytes
        .split_at_checked(count.checked_mul(width).ok_or(INVALID)?)
        .ok_or(INVALID)?;
    *bytes = tail;
    Ok(SafeBytes(head))
}
