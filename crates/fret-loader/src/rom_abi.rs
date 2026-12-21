//! Frozen ABI v1 preorder records shared by TemplateRom, SkinAndKeyframe, and ModOverrides.

use crate::{BundleRole, DagOwnerKind, LoadError, SafeBytes};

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
pub const ROM_MOTION_TRACK_LEN: usize = 52;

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
pub const ROM_NODE_FLAGS: u16 = ROM_NODE_COMPONENT
    | ROM_NODE_TEXT
    | ROM_NODE_SECRET
    | ROM_NODE_CLIP_X
    | ROM_NODE_CLIP_Y
    | ROM_NODE_TRUNCATE
    | ROM_NODE_NEAREST
    | ROM_NODE_RTL
    | ROM_NODE_NO_HIT
    | ROM_NODE_DECORATIVE
    | ROM_NODE_CONTENTS
    | ROM_NODE_HIDDEN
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
/// Layout FLIP track, with an optional shared element key.
pub const ROM_MOTION_FLIP: u16 = 1 << 10;
/// Paint the FLIP by scaling the destination box. Requires `ROM_MOTION_FLIP`.
pub const ROM_MOTION_FLIP_SCALE: u16 = 1 << 11;
/// Maximum duration of an authored layout FLIP in milliseconds.
pub const ROM_FLIP_MAX_DURATION_MS: f32 = 60_000.0;
pub const ROM_MOTION_FLAGS: u16 = ROM_MOTION_EXIT
    | ROM_MOTION_INFINITE
    | ROM_MOTION_KEEP
    | ROM_MOTION_ENTER
    | (3 << ROM_MOTION_FILL_SHIFT)
    | (3 << ROM_MOTION_DIRECTION_SHIFT)
    | ROM_MOTION_TRANSITION
    | ROM_MOTION_CHOREOGRAPHY
    | ROM_MOTION_FLIP
    | ROM_MOTION_FLIP_SCALE;

const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;
const MAX_TREE_DEPTH: usize = 128;

/// Header of a named owner in TemplateRom or SkinAndKeyframe.
#[derive(Debug, Clone, Copy)]
pub struct RomOwnerHeader {
    pub id: u16,
    pub name: u32,
    pub binding_count: usize,
}

impl RomOwnerHeader {
    pub fn read(bytes: &mut &[u8], kind: DagOwnerKind) -> Result<Self, LoadError> {
        let header = take(bytes, 1, ROM_OWNER_HEADER_LEN)?;
        if header.u8_at(2).and_then(DagOwnerKind::from_u8) != Some(kind)
            || header.u8_at(3) != Some(0)
        {
            return Err(INVALID);
        }
        Ok(Self {
            id: header.u16_le(0).ok_or(INVALID)?,
            name: header.u32_le(4).ok_or(INVALID)?,
            binding_count: header.u32_le(8).ok_or(INVALID)? as usize,
        })
    }
}

/// A structurally checked preorder record. `end` is the exclusive record index of its subtree.
#[derive(Debug)]
pub struct RomTreeRecord<'a> {
    pub tag: RomRecordTag,
    pub end: usize,
    pub symbol: u32,
    pub handle: u32,
    pub flags: u16,
    pub refs: &'a [[u8; 4]],
    pub payload: &'a [[u8; 4]],
}

impl<'a> RomTreeRecord<'a> {
    /// Returns `(name, slot, type)` words for the node's output ports.
    pub fn output_ports(&self) -> Result<&'a [[[u8; 4]; 3]], LoadError> {
        if self.tag != RomRecordTag::Node || self.flags & ROM_NODE_TEXT != 0 {
            return Ok(&[]);
        }
        let port_start = usize::from(self.flags & ROM_NODE_COMPONENT != 0);
        let (ports, tail) = self
            .payload
            .get(port_start..)
            .ok_or(INVALID)?
            .as_chunks::<3>();
        tail.is_empty().then_some(ports).ok_or(INVALID)
    }
}

/// Reads the declared records of one ROM owner using bounded preorder traversal.
#[derive(Debug)]
pub struct RomTree<'cursor, 'bytes> {
    bytes: &'cursor mut &'bytes [u8],
    count: usize,
    binding_count: usize,
    index: usize,
    depth: usize,
    ends: [usize; MAX_TREE_DEPTH],
}

impl<'cursor, 'bytes> RomTree<'cursor, 'bytes> {
    pub fn new(bytes: &'cursor mut &'bytes [u8], binding_count: usize) -> Result<Self, LoadError> {
        let count = take(bytes, 1, 4)?.u32_le(0).ok_or(INVALID)? as usize;
        if count == 0 || count > bytes.len() / ROM_TREE_RECORD_LEN {
            return Err(INVALID);
        }
        Ok(Self {
            bytes,
            count,
            binding_count,
            index: 0,
            depth: 0,
            ends: [0; MAX_TREE_DEPTH],
        })
    }

    pub fn record_count(&self) -> usize {
        self.count
    }

    pub fn read_record(&mut self) -> Result<RomTreeRecord<'bytes>, LoadError> {
        let index = self.index;
        if index >= self.count {
            return Err(INVALID);
        }
        let mut parent_end = self.parent_end();
        while parent_end == Some(index) {
            self.depth -= 1;
            parent_end = self.parent_end();
        }

        let header = take(self.bytes, 1, ROM_TREE_RECORD_LEN)?;
        let end = index
            .checked_add(header.u32_le(4).ok_or(INVALID)? as usize)
            .filter(|&end| end > index)
            .ok_or(INVALID)?;
        if parent_end.map_or(index != 0 || end != self.count, |limit| end > limit) {
            return Err(INVALID);
        }
        *self
            .ends
            .get_mut(self.depth)
            .ok_or(LoadError::QuotaExceededFailClosed)? = end;
        self.depth += 1;
        self.index += 1;

        let tag = header
            .u16_le(0)
            .and_then(RomRecordTag::from_u16)
            .ok_or(INVALID)?;
        let flags = header.u16_le(16).ok_or(INVALID)?;
        match tag {
            RomRecordTag::Node => {
                let kinds = ROM_NODE_COMPONENT | ROM_NODE_TEXT;
                if flags & !ROM_NODE_FLAGS != 0 || flags & kinds == kinds {
                    return Err(INVALID);
                }
            }
            RomRecordTag::FillSlot if flags & !ROM_FILL_RELAY != 0 => return Err(INVALID),
            _ => {}
        }
        let refs = usize::from(header.u16_le(2).ok_or(INVALID)?);
        let payload = usize::from(header.u16_le(18).ok_or(INVALID)?);
        let words = take(self.bytes, refs + payload, 4)?.0.as_chunks::<4>().0;
        let (refs, payload) = words.split_at_checked(refs).ok_or(INVALID)?;
        if refs
            .iter()
            .any(|&word| u32::from_le_bytes(word) as usize >= self.binding_count)
        {
            return Err(INVALID);
        }
        Ok(RomTreeRecord {
            tag,
            end,
            symbol: header.u32_le(8).ok_or(INVALID)?,
            handle: header.u32_le(12).ok_or(INVALID)?,
            flags,
            refs,
            payload,
        })
    }

    fn parent_end(&self) -> Option<usize> {
        self.depth
            .checked_sub(1)
            .and_then(|index| self.ends.get(index))
            .copied()
    }
}

/// Checks section framing, owner roots, tree topology, and local record fields.
pub(crate) fn verify_template_rom(mut bytes: &[u8], component_count: u32) -> Result<(), LoadError> {
    let header = take(&mut bytes, 1, 16)?;
    if header.u32_le(0) != Some(component_count) {
        return Err(INVALID);
    }
    for _ in 0..component_count {
        let owner = RomOwnerHeader::read(&mut bytes, DagOwnerKind::AppComponent)?;
        verify_tree(&mut bytes, owner.binding_count, |tag| {
            tag == RomRecordTag::Component
        })?;
    }
    for (count_offset, reserved) in [(4, 17), (8, 20)] {
        let rows = take(
            &mut bytes,
            header.u32_le(count_offset).ok_or(INVALID)? as usize,
            24,
        )?;
        if rows
            .0
            .as_chunks::<24>()
            .0
            .iter()
            .any(|row| !SafeBytes(row).is_all_zero(reserved, 24))
        {
            return Err(INVALID);
        }
    }
    for _ in 0..header.u32_le(12).ok_or(INVALID)? {
        let owner = RomOwnerHeader::read(&mut bytes, DagOwnerKind::AppComponent)?;
        verify_tree(&mut bytes, owner.binding_count, |tag| {
            matches!(
                tag,
                RomRecordTag::Extern
                    | RomRecordTag::State
                    | RomRecordTag::Computed
                    | RomRecordTag::ContextDecl
                    | RomRecordTag::Keymap
                    | RomRecordTag::ConstDecl
                    | RomRecordTag::PureAlias
            )
        })?;
    }
    bytes.is_empty().then_some(()).ok_or(INVALID)
}

fn verify_tree(
    bytes: &mut &[u8],
    binding_count: usize,
    valid_root: impl Fn(RomRecordTag) -> bool,
) -> Result<(), LoadError> {
    let mut tree = RomTree::new(bytes, binding_count)?;
    let mut output_slots = [0u64; (u16::MAX as usize + 1) / 64];
    for index in 0..tree.record_count() {
        let record = tree.read_record()?;
        if index == 0 && !valid_root(record.tag) {
            return Err(INVALID);
        }
        match record.tag {
            RomRecordTag::ForNode if record.payload.len() != 7 => return Err(INVALID),
            RomRecordTag::State
                if !record.refs.is_empty() && !matches!(record.payload, [] | [[_, _, 0, 0]]) =>
            {
                return Err(INVALID);
            }
            _ => {}
        }
        for &[_, slot, ty] in record.output_ports()? {
            let slot = u16::try_from(u32::from_le_bytes(slot)).map_err(|_| INVALID)?;
            u16::try_from(u32::from_le_bytes(ty)).map_err(|_| INVALID)?;
            let word = output_slots
                .get_mut(usize::from(slot) / 64)
                .ok_or(INVALID)?;
            let mask = 1u64 << (slot % 64);
            if *word & mask != 0 {
                return Err(INVALID);
            }
            *word |= mask;
        }
    }

    for row in take(bytes, binding_count, ROM_BINDING_LEN)?
        .0
        .as_chunks::<ROM_BINDING_LEN>()
        .0
    {
        let row = SafeBytes(row);
        let pool = row.u8_at(13).ok_or(INVALID)?;
        if pool > 5 || row.u16_le(14) != Some(0) || (pool == 0 && row.u32_le(16) != Some(0)) {
            return Err(INVALID);
        }
    }
    Ok(())
}

/// Timing and phase fields shared by the two v1 motion track tables.
#[derive(Debug, Clone, Copy)]
pub struct RomMotionTiming {
    pub duration_ms: f32,
    pub delay_ms: f32,
    pub iterations: f32,
    pub flags: u16,
}

impl RomMotionTiming {
    pub fn decode(record: &[u8; ROM_MOTION_TRACK_LEN]) -> Result<Self, LoadError> {
        let raw = SafeBytes(record);
        let duration_ms = raw.f32_le(0).ok_or(INVALID)?;
        let delay_ms = raw.f32_le(4).ok_or(INVALID)?;
        let iterations = raw.f32_le(8).ok_or(INVALID)?;
        let flags = raw.u16_le(12).ok_or(INVALID)?;
        let phases = ROM_MOTION_ENTER | ROM_MOTION_EXIT;
        if raw.u16_le(26) != Some(0)
            || flags & !ROM_MOTION_FLAGS != 0
            || flags & phases == phases
            || ![duration_ms, delay_ms, iterations]
                .into_iter()
                .all(f32::is_finite)
        {
            return Err(INVALID);
        }
        let flip_flags = ROM_MOTION_FLIP | ROM_MOTION_FLIP_SCALE;
        if flags & ROM_MOTION_FLIP != 0 {
            if flags & !flip_flags != 0
                || !(0.0..=ROM_FLIP_MAX_DURATION_MS).contains(&duration_ms)
                || delay_ms != 0.0
                || iterations != 1.0
                || raw.u16_le(24) != Some(u16::MAX)
                || raw.u32_le(28) == Some(u32::MAX)
                || raw.u32_le(32) == Some(u32::MAX)
                || [36, 40, 48]
                    .into_iter()
                    .any(|offset| raw.u32_le(offset) != Some(u32::MAX))
            {
                return Err(INVALID);
            }
        } else if flags & ROM_MOTION_FLIP_SCALE != 0 {
            return Err(INVALID);
        }
        Ok(Self {
            duration_ms,
            delay_ms,
            iterations,
            flags,
        })
    }
}

fn verify_tracks(bytes: &mut &[u8], count: usize, role: BundleRole) -> Result<(), LoadError> {
    for record in take(bytes, count, ROM_MOTION_TRACK_LEN)?
        .0
        .as_chunks::<ROM_MOTION_TRACK_LEN>()
        .0
    {
        if RomMotionTiming::decode(record)?.flags & ROM_MOTION_FLIP != 0 && role != BundleRole::App
        {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
    }
    Ok(())
}

pub(crate) fn verify_skin_and_keyframes(
    mut bytes: &[u8],
    owner_count: u32,
    role: BundleRole,
) -> Result<(), LoadError> {
    let header = take(&mut bytes, 1, 16)?;
    if header.u32_le(0) != Some(owner_count) {
        return Err(INVALID);
    }
    let kind = match role {
        BundleRole::App => DagOwnerKind::AppSkin,
        BundleRole::Mod => DagOwnerKind::ModSkin,
    };
    for _ in 0..owner_count {
        let owner = RomOwnerHeader::read(&mut bytes, kind)?;
        verify_tree(&mut bytes, owner.binding_count, |_| true)?;
    }
    verify_tracks(&mut bytes, header.u32_le(4).ok_or(INVALID)? as usize, role)?;
    take(&mut bytes, header.u32_le(8).ok_or(INVALID)? as usize, 12)?;
    for _ in 0..header.u32_le(12).ok_or(INVALID)? {
        let lut = take(&mut bytes, 1, 16)?;
        take(&mut bytes, usize::from(lut.u16_le(6).ok_or(INVALID)?), 8)?;
        for _ in 0..lut.u16_le(8).ok_or(INVALID)? {
            let row = take(&mut bytes, 1, 4)?;
            take(&mut bytes, row.u32_le(0).ok_or(INVALID)? as usize, 8)?;
        }
        take(&mut bytes, usize::from(lut.u16_le(10).ok_or(INVALID)?), 2)?;
    }
    bytes.is_empty().then_some(()).ok_or(INVALID)
}

pub(crate) fn verify_mod_overrides(mut bytes: &[u8], part_count: u32) -> Result<(), LoadError> {
    let header = take(&mut bytes, 1, 16)?;
    if header.u32_le(0) != Some(part_count) || !header.is_all_zero(4, 16) {
        return Err(INVALID);
    }
    for _ in 0..part_count {
        let part = take(&mut bytes, 1, 32)?;
        take(&mut bytes, part.u32_le(20).ok_or(INVALID)? as usize, 8)?;
        verify_tracks(
            &mut bytes,
            part.u32_le(28).ok_or(INVALID)? as usize,
            BundleRole::Mod,
        )?;
        verify_tree(
            &mut bytes,
            part.u32_le(24).ok_or(INVALID)? as usize,
            |tag| tag == RomRecordTag::ModPartBody,
        )?;
    }
    bytes.is_empty().then_some(()).ok_or(INVALID)
}

fn take<'a>(bytes: &mut &'a [u8], count: usize, width: usize) -> Result<SafeBytes<'a>, LoadError> {
    let (head, tail) = bytes
        .split_at_checked(count.checked_mul(width).ok_or(INVALID)?)
        .ok_or(INVALID)?;
    *bytes = tail;
    Ok(SafeBytes(head))
}
