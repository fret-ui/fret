//! Frozen ABI v1 preorder records shared by TemplateRom, SkinAndKeyframe, and ModOverrides.

use crate::{
    AdmissionLimits, BundleRole, DagOwnerKind, LoadError, SafeBytes, WireAttachment,
    check_skin_lut_budget,
};

/// Widened 32-bit ROM pseudo-state bitmask aligned bit-for-bit with `fret_core::PseudoState` (`G08`/`G17`).
///
/// Bits `0..=23` are defined (`0x00FF_FFFF`, including `FIRST_ITEM = 1 << 22` and `LAST_ITEM = 1 << 23`).
/// Reserved high bits `24..=31` (`0xFF00_0000`) MUST be zero in every `.fretb` artifact.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PseudoStateMask(u32);

const _: () = assert!(core::mem::size_of::<PseudoStateMask>() == 4);

impl PseudoStateMask {
    /// Mask with no pseudo-state bits set.
    pub const EMPTY: Self = Self(0);
    pub(crate) const ABI_BITS: &[u32] = &[
        Self::HOVERED,
        Self::ACTIVE,
        Self::FOCUSED,
        Self::FOCUS_VISIBLE,
        Self::DISABLED,
        Self::DRAG_OVER,
        Self::CHECKED,
        Self::SELECTED,
        Self::FOCUS_WITHIN,
        Self::INVALID,
        Self::READ_ONLY,
        Self::INDETERMINATE,
        Self::OPEN,
        Self::EXITING,
        Self::ENGAGED,
        Self::FOCUS_VISIBLE_WITHIN,
        Self::STARTING,
        Self::ENDING,
        Self::EMPTY_STATE,
        Self::PLACEHOLDER_SHOWN,
        Self::DRAGGING,
        Self::RESIZING,
        Self::FIRST_ITEM,
        Self::LAST_ITEM,
        Self::VALID_BITS,
        Self::RESERVED_BITS,
    ];
    /// Pointer is over the node.
    pub const HOVERED: u32 = 1 << 0;
    /// Control is in its active press state.
    pub const ACTIVE: u32 = 1 << 1;
    /// Node owns input focus.
    pub const FOCUSED: u32 = 1 << 2;
    /// Focus indication is visible on the node.
    pub const FOCUS_VISIBLE: u32 = 1 << 3;
    /// Control is unavailable for interaction.
    pub const DISABLED: u32 = 1 << 4;
    /// Drag pointer is over this target.
    pub const DRAG_OVER: u32 = 1 << 5;
    /// Checkable control is on.
    pub const CHECKED: u32 = 1 << 6;
    /// Item belongs to the current selection.
    pub const SELECTED: u32 = 1 << 7;
    /// Focus lies within this subtree.
    pub const FOCUS_WITHIN: u32 = 1 << 8;
    /// Control value fails validation.
    pub const INVALID: u32 = 1 << 9;
    /// User edits are disallowed.
    pub const READ_ONLY: u32 = 1 << 10;
    /// Checkable control has a mixed value.
    pub const INDETERMINATE: u32 = 1 << 11;
    /// Disclosure or popup is open.
    pub const OPEN: u32 = 1 << 12;
    /// Node is in its exit phase.
    pub const EXITING: u32 = 1 << 13;
    /// Controller reports an engaged interaction.
    pub const ENGAGED: u32 = 1 << 14;
    /// Visible focus lies within this subtree.
    pub const FOCUS_VISIBLE_WITHIN: u32 = 1 << 15;
    /// Controller reports the starting phase.
    pub const STARTING: u32 = 1 << 16;
    /// Controller reports the ending phase.
    pub const ENDING: u32 = 1 << 17;
    /// Control reports empty content.
    pub const EMPTY_STATE: u32 = 1 << 18;
    /// Placeholder is visible in place of a value.
    pub const PLACEHOLDER_SHOWN: u32 = 1 << 19;
    /// Node is being dragged.
    pub const DRAGGING: u32 = 1 << 20;
    /// Node is being resized.
    pub const RESIZING: u32 = 1 << 21;
    /// First member of an item group.
    pub const FIRST_ITEM: u32 = 1 << 22;
    /// Last member of an item group.
    pub const LAST_ITEM: u32 = 1 << 23;

    /// Bitwise OR of all 24 defined `PseudoState` flags (`0x00FF_FFFF`).
    pub const VALID_BITS: u32 = (1 << 24) - 1;
    /// Reserved high bits (`24..=31`, `0xFF00_0000`) that MUST be zero in `.fretb`.
    pub const RESERVED_BITS: u32 = !Self::VALID_BITS;

    /// Container guards can read lexical contrast (zero) and compact RTL.
    /// Wide images encode RTL as a view token, so bit six is interactive there.
    pub const fn allowed_in_container(mask: u32, wide: bool) -> bool {
        mask == 0 || (!wide && mask == 1 << 6)
    }

    /// Decodes a 32-bit pseudo-state mask, rejecting any non-zero reserved high bit (`24..=31`).
    #[inline]
    pub const fn from_raw(raw: u32) -> Result<Self, LoadError> {
        if (raw & Self::RESERVED_BITS) != 0 {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        Ok(Self(raw))
    }

    /// Decodes a little-endian 4-byte pseudo-state mask, rejecting reserved high bits.
    #[inline]
    pub const fn from_le_bytes(bytes: [u8; 4]) -> Result<Self, LoadError> {
        Self::from_raw(u32::from_le_bytes(bytes))
    }

    /// Decodes a split `(lo, hi)` `u16` pair as encoded in `OP_LOAD_PSEUDO_STATE(arg_a, arg_b, 0)`.
    #[inline]
    pub const fn from_split_u16(lo: u16, hi: u16) -> Result<Self, LoadError> {
        Self::from_raw((lo as u32) | ((hi as u32) << 16))
    }

    /// Returns the validated 32-bit bitmask.
    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns the low 16 bits (`0..=15`).
    #[inline]
    pub const fn lo_u16(self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }

    /// Returns the high 16 bits (`16..=31`; bits `24..=31` are guaranteed zero).
    #[inline]
    pub const fn hi_u16(self) -> u16 {
        (self.0 >> 16) as u16
    }

    /// Encodes the validated mask into little-endian bytes.
    #[inline]
    pub const fn to_le_bytes(self) -> [u8; 4] {
        self.0.to_le_bytes()
    }

    /// Returns the number of set pseudo-state bits (`0..=24`).
    #[inline]
    pub const fn count_ones(self) -> u32 {
        self.0.count_ones()
    }

    /// Returns `true` iff every bit set in `other` is set in `self`.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` iff any bit is set in both `self` and `other`.
    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

macro_rules! rom_record_tags {
    ($($tag:ident = $number:literal),+ $(,)?) => {
        /// The 16-bit tag at the start of a structural ROM record.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum RomRecordTag {
            $(
                #[doc = concat!("Encoded as preorder tag `", stringify!($number), "` in ABI v1.")]
                $tag = $number,
            )+
        }

        impl RomRecordTag {
            pub(crate) const ALL: &[Self] = &[$(Self::$tag,)+];

            /// Decodes a structural tag, returning `None` for unassigned values.
            pub const fn from_u16(raw: u16) -> Option<Self> {
                match raw {
                    $($number => Some(Self::$tag),)+
                    _ => None,
                }
            }

            /// Encodes the record tag as a little-endian word.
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
    WireAttach = 197,
    StateScope = 198,
    ThemePatch = 199,
    Arg = 210,
}

crate::fingerprint::abi_constants! { ROM_CONSTANTS;
    pub(crate) const ROM_SECTION_HEADER_LEN: usize = 16;
    const ROM_WORD_LEN: usize = 4;
    const ROM_OUTPUT_PORT_WORDS: usize = 3;
    const ROM_FOR_NODE_WORDS: usize = 7;
    const ROM_TEMPLATE_ROW_LEN: usize = 24;
    const ROM_BINDING_FORWARD: u16 = 3;
    const ROM_BINDING_MAX_POOL: u8 = 5;
    const ROM_SYMBOL_HEADER_LEN: usize = 32;
    const ROM_SYMBOL_INDEX_LEN: usize = 8;
    const ROM_KEYFRAME_POINT_LEN: usize = 12;
    const SKIN_LUT_HEADER_LEN: usize = 16;
    const SKIN_LUT_PARAM_LEN: usize = 8;
    const SKIN_LUT_GUARD_LEN: usize = 8;
    const SKIN_LUT_ENTRY_LEN: usize = 2;
    const MOD_OVERRIDE_PART_LEN: usize = 32;
    const MOD_OVERRIDE_GUARD_LEN: usize = 8;
    /// Byte length of a named owner header.
    pub const ROM_OWNER_HEADER_LEN: usize = 12;
    /// Fixed bytes before a record’s references and payload.
    pub const ROM_TREE_RECORD_LEN: usize = 20;
    /// Byte stride of binding descriptors.
    pub const ROM_BINDING_LEN: usize = 20;
    /// Byte stride of motion tracks.
    pub const ROM_MOTION_TRACK_LEN: usize = 52;

    /// Marks a component instance.
    pub const ROM_NODE_COMPONENT: u16 = 1 << 0;
    /// Marks a text node.
    pub const ROM_NODE_TEXT: u16 = 1 << 1;
    /// Marks sensitive text content.
    pub const ROM_NODE_SECRET: u16 = 1 << 2;
    /// Clip horizontal overflow.
    pub const ROM_NODE_CLIP_X: u16 = 1 << 3;
    /// Clip vertical overflow.
    pub const ROM_NODE_CLIP_Y: u16 = 1 << 4;
    /// Truncate overflowing text.
    pub const ROM_NODE_TRUNCATE: u16 = 1 << 5;
    /// Use nearest-neighbor sampling.
    pub const ROM_NODE_NEAREST: u16 = 1 << 6;
    /// Select right-to-left direction.
    pub const ROM_NODE_RTL: u16 = 1 << 7;
    /// Exclude the node from hit testing.
    pub const ROM_NODE_NO_HIT: u16 = 1 << 8;
    /// Mark the node as decorative.
    pub const ROM_NODE_DECORATIVE: u16 = 1 << 9;
    /// Select contents-only layout.
    pub const ROM_NODE_CONTENTS: u16 = 1 << 10;
    /// Mark the node as hidden.
    pub const ROM_NODE_HIDDEN: u16 = 1 << 11;
    /// Opt-in `@item_group` container flag maintaining `.first_item`/`.last_item` (`G08`).
    pub const ROM_NODE_ITEM_GROUP: u16 = 1 << 14;
    /// Union of supported node flags.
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
        | ROM_NODE_ITEM_GROUP;

    /// Relay a supplied slot argument.
    pub const ROM_FILL_RELAY: u16 = 1 << 0;

    /// Directive flag marking a `@portal` boundary on `Directive` / `DirectiveAttachment` records.
    pub const ROM_DIRECTIVE_PORTAL: u16 = 1 << 0;

    /// `StateScope` record flag: declares a nominal same-tree `state_scope` provider.
    pub const ROM_STATE_SCOPE_PROVIDER: u16 = 1 << 0;
    /// `StateScope` record flag: binds to an active intra-template `state_scope` provider.
    pub const ROM_STATE_SCOPE_CONSUMER: u16 = 1 << 1;
    /// `StateScope` record flag: binds to a same-tree ancestor component's `state_scope` via `0x10`.
    pub const ROM_STATE_SCOPE_IMPORTED_CONSUMER: u16 = 1 << 2;
    /// Consumer bound to a private handle after lexical projection.
    pub const ROM_STATE_SCOPE_SIBLING: u16 = 1 << 3;
    /// Valid state scope record kinds.
    pub const ROM_STATE_SCOPE_FLAGS: u16 =
        ROM_STATE_SCOPE_PROVIDER | ROM_STATE_SCOPE_CONSUMER | ROM_STATE_SCOPE_IMPORTED_CONSUMER | ROM_STATE_SCOPE_SIBLING;

    /// Bit 31 of the TemplateRom global count selects canonical pseudo masks.
    pub const TEMPLATE_WIDE_PSEUDO: u32 = 1 << 31;
    /// WhenBlock carries independent precedence and implicit disabled filtering.
    pub const WHEN_TIER_MASK: u16 = 3;
    /// Apply the automatic disabled-state gate.
    pub const WHEN_AUTO_DISABLED: u16 = 4;

    /// Bit 31 of `0x09 SkinAndKeyframe` `header[12..16]` selecting 20-byte wide `u32` `PseudoStateMask` LUT headers.
    pub const SKIN_AND_KEYFRAME_WIDE_LUT_BIT: u32 = 1 << 31;
    /// Byte length of one widened 32-bit `PseudoStateMask` LUT header (`SkinLutHeader`).
    pub const SKIN_LUT_WIDE_HEADER_LEN: usize = 20;
    /// Header flag in `0x0E ModOverrides` (`header[4..8]`) selecting 12-byte wide `u32` `PseudoStateMask` guard buckets.
    pub const MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK: u32 = 1 << 0;
    /// Byte length of one widened 32-bit `ModOverrideGuard` bucket.
    pub const MOD_OVERRIDE_GUARD_WIDE_LEN: usize = 12;

    /// Play during exit.
    pub const ROM_MOTION_EXIT: u16 = 1 << 0;
    /// Repeat without a finite iteration bound.
    pub const ROM_MOTION_INFINITE: u16 = 1 << 1;
    /// Keep playback under reduced motion.
    pub const ROM_MOTION_KEEP: u16 = 1 << 2;
    /// Play during entry.
    pub const ROM_MOTION_ENTER: u16 = 1 << 3;
    /// Bit offset of the motion fill mode.
    pub const ROM_MOTION_FILL_SHIFT: u16 = 4;
    /// Bit offset of the playback direction.
    pub const ROM_MOTION_DIRECTION_SHIFT: u16 = 6;
    /// Mark a property transition.
    pub const ROM_MOTION_TRANSITION: u16 = 1 << 8;
    /// Mark a choreography track.
    pub const ROM_MOTION_CHOREOGRAPHY: u16 = 1 << 9;
    /// Layout FLIP track, with an optional shared element key.
    pub const ROM_MOTION_FLIP: u16 = 1 << 10;
    /// Paint the FLIP by scaling the destination box. Requires `ROM_MOTION_FLIP`.
    pub const ROM_MOTION_FLIP_SCALE: u16 = 1 << 11;
    /// Maximum duration of an authored layout FLIP in milliseconds.
    pub const ROM_FLIP_MAX_DURATION_MS: f32 = 60_000.0;
    /// Union of supported motion track flags.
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
}

const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;
const MAX_TREE_DEPTH: usize = 128;

/// Header of a named owner in TemplateRom or SkinAndKeyframe.
#[derive(Debug, Clone, Copy)]
pub struct RomOwnerHeader {
    /// Local owner ID used by expression descriptors.
    pub id: u16,
    /// Symbol identifying the owner’s name.
    pub name: u32,
    /// Upper bound on local binding reference indices.
    pub binding_count: usize,
}

impl RomOwnerHeader {
    /// Consumes one header and checks the owner kind and reserved byte.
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
    /// Production determining how to interpret this record.
    pub tag: RomRecordTag,
    /// Exclusive preorder index following the subtree.
    pub end: usize,
    /// Symbol word interpreted according to the record tag.
    pub symbol: u32,
    /// Handle word interpreted according to the record tag.
    pub handle: u32,
    /// Tag-specific behavior bits.
    pub flags: u16,
    /// Little-endian indices into the owner’s binding table.
    pub refs: &'a [[u8; 4]],
    /// Tag-specific data in four-byte words.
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
            .as_chunks::<ROM_OUTPUT_PORT_WORDS>();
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
    /// Consumes the record count and starts a bounded preorder traversal.
    pub fn new(bytes: &'cursor mut &'bytes [u8], binding_count: usize) -> Result<Self, LoadError> {
        let count = take(bytes, 1, ROM_WORD_LEN)?.u32_le(0).ok_or(INVALID)? as usize;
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

    /// Returns the original number of records, including the root.
    pub fn record_count(&self) -> usize {
        self.count
    }

    /// Consumes the next record, checking nesting and binding references.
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
                let text_item_group = ROM_NODE_TEXT | ROM_NODE_ITEM_GROUP;
                if flags & !ROM_NODE_FLAGS != 0
                    || flags & kinds == kinds
                    || flags & text_item_group == text_item_group
                {
                    return Err(INVALID);
                }
            }
            RomRecordTag::WhenBlock if flags & !(WHEN_TIER_MASK | WHEN_AUTO_DISABLED) != 0 => {
                return Err(INVALID);
            }
            RomRecordTag::FillSlot if flags & !ROM_FILL_RELAY != 0 => return Err(INVALID),
            RomRecordTag::Directive | RomRecordTag::DirectiveAttachment
                if flags & !ROM_DIRECTIVE_PORTAL != 0 =>
            {
                return Err(INVALID);
            }
            _ => {}
        }
        let refs = usize::from(header.u16_le(2).ok_or(INVALID)?);
        let payload = usize::from(header.u16_le(18).ok_or(INVALID)?);
        let words = take(self.bytes, refs + payload, ROM_WORD_LEN)?
            .0
            .as_chunks::<ROM_WORD_LEN>()
            .0;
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

    // Actuals encode the binding mode on their first child. Peek without
    // advancing the preorder cursor or accepting a sibling's flags.
    fn forwarded_actual(&self, actual: &RomTreeRecord<'_>) -> bool {
        let next = SafeBytes(self.bytes);
        actual.tag == RomRecordTag::Actual
            && self.index < actual.end
            && next.u16_le(0).and_then(RomRecordTag::from_u16) == Some(RomRecordTag::Binding)
            && next
                .u16_le(16)
                .is_some_and(|flags| flags & ROM_BINDING_FORWARD == ROM_BINDING_FORWARD)
    }

    fn parent_end(&self) -> Option<usize> {
        self.depth
            .checked_sub(1)
            .and_then(|index| self.ends.get(index))
            .copied()
    }
}

/// Execution context of a ROM tree verifier (`P0-1`, `P1-1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RomTreeContext {
    AppTemplate,
    AppSkin,
    ModSkin,
    ModOverride,
}

#[derive(Debug, Clone, Copy, Default)]
struct NodeFrame {
    record_index: usize,
    end: usize,
    is_portal: bool,
    body_or_scope_seen: bool,
}

/// Summary of cross-section ROM references discovered while verifying `0x0B TemplateRom`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TemplateRomSummary {
    pub(crate) max_imported_scope_id: Option<u16>,
    pub(crate) imported_scope_count: u32,
    pub(crate) max_theme_patch_context_id: Option<u16>,
    pub(crate) max_wire_sparse_edge_index: Option<u32>,
    pub(crate) wire_record_count: u32,
    pub(crate) custom_wire_record_count: u32,
    pub(crate) max_custom_wire_index: Option<u32>,
    pub(crate) features: u64,
    pub(crate) state_scope_provider_count: u32,
    pub(crate) state_scope_consumer_count: u32,
}

/// Reader requirement shared by root spreads and exported part masks.
const fn layout_capability_abi_feature(mask: u16) -> u64 {
    let layout = mask & crate::CAP_LAYOUT;
    if layout != 0 && layout != crate::CAP_LAYOUT {
        crate::ABI_FEAT_SPLIT_LAYOUT_CAPS
    } else {
        0
    }
}

/// Validates a serialized template section and derives its reader requirements.
pub fn template_rom_features(
    bytes: &[u8],
    count: u32,
    limits: &AdmissionLimits,
) -> Result<u64, LoadError> {
    Ok(verify_template_rom(bytes, count, limits)?.features)
}

/// Checks section framing, owner roots, tree topology, and local record fields.
pub(crate) fn verify_template_rom(
    mut bytes: &[u8],
    component_count: u32,
    limits: &AdmissionLimits,
) -> Result<TemplateRomSummary, LoadError> {
    let header = take(&mut bytes, 1, ROM_SECTION_HEADER_LEN)?;
    if header.u32_le(0) != Some(component_count) {
        return Err(INVALID);
    }
    let mut summary = TemplateRomSummary::default();
    for _ in 0..component_count {
        let owner = RomOwnerHeader::read(&mut bytes, DagOwnerKind::AppComponent)?;
        verify_tree(
            &mut bytes,
            owner.binding_count,
            RomTreeContext::AppTemplate,
            limits,
            &mut summary,
            |tag| tag == RomRecordTag::Component,
        )?;
    }
    for (count_offset, reserved) in [(4, 18), (8, 20)] {
        let rows = take(
            &mut bytes,
            header.u32_le(count_offset).ok_or(INVALID)? as usize,
            ROM_TEMPLATE_ROW_LEN,
        )?;
        for row in rows.0.as_chunks::<ROM_TEMPLATE_ROW_LEN>().0 {
            let row = SafeBytes(row);
            if !row.is_all_zero(reserved, ROM_TEMPLATE_ROW_LEN) {
                return Err(INVALID);
            }
            if count_offset == 4 {
                let caps = row.u16_le(16).ok_or(INVALID)?;
                if caps & !crate::CAP_CONTROL != 0 {
                    return Err(INVALID);
                }
                summary.features |= layout_capability_abi_feature(caps);
            }
        }
    }
    for _ in 0..(header.u32_le(12).ok_or(INVALID)? & !TEMPLATE_WIDE_PSEUDO) {
        let owner = RomOwnerHeader::read(&mut bytes, DagOwnerKind::AppComponent)?;
        verify_tree(
            &mut bytes,
            owner.binding_count,
            RomTreeContext::AppTemplate,
            limits,
            &mut summary,
            |tag| {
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
            },
        )?;
    }
    bytes.is_empty().then_some(summary).ok_or(INVALID)
}

// Read only the fixed-layout slice needed by the property verifier. All offsets
// are relative to the type section, including when it follows the template.
fn verify_record_layout(
    prop: crate::schema::BuiltinProp,
    ty: u16,
    types: SafeBytes<'_>,
) -> Result<(), LoadError> {
    use crate::{FIRST_NOMINAL_TYPE_ID, NULLABLE_TYPE_BIT, NominalTypeKind, schema::BuiltinProp};
    let base = ty & !NULLABLE_TYPE_BIT;
    if base < FIRST_NOMINAL_TYPE_ID
        || (prop != BuiltinProp::TextStyle && prop.record_fields().is_none())
    {
        return Ok(());
    }
    let total = types.u32_le(0).ok_or(INVALID)? as usize;
    let headers = SafeBytes(
        types
            .slice(
                crate::TYPE_TABLE_HEADER_LEN,
                total
                    .checked_mul(crate::NOMINAL_TYPE_HEADER_LEN)
                    .ok_or(INVALID)?,
            )
            .ok_or(INVALID)?,
    );
    let children = SafeBytes(
        types
            .slice(
                crate::TYPE_TABLE_HEADER_LEN + headers.0.len(),
                (types.u32_le(4).ok_or(INVALID)? as usize)
                    .checked_mul(crate::TYPE_CHILD_LEN)
                    .ok_or(INVALID)?,
            )
            .ok_or(INVALID)?,
    );
    let mut id = base;
    // Shadow layers travel as either a single record or a list of records.
    for depth in 0..=1 {
        let index = usize::from(id.checked_sub(FIRST_NOMINAL_TYPE_ID).ok_or(INVALID)?);
        let header = SafeBytes(
            headers
                .slice(
                    index * crate::NOMINAL_TYPE_HEADER_LEN,
                    crate::NOMINAL_TYPE_HEADER_LEN,
                )
                .ok_or(INVALID)?,
        );
        let kind = header
            .u8_at(0)
            .and_then(NominalTypeKind::from_u8)
            .ok_or(INVALID)?;
        if header.u8_at(1) != Some(0) {
            return Err(INVALID);
        }
        let first = header.u32_le(4).ok_or(INVALID)? as usize;
        let count = header.u16_le(8).ok_or(INVALID)?;
        let child = |i: u16| {
            children.u16_le(
                first
                    .checked_add(usize::from(i))?
                    .checked_mul(crate::TYPE_CHILD_LEN)?,
            )
        };
        if depth == 0
            && prop == BuiltinProp::BoxShadow
            && kind == NominalTypeKind::List
            && count == 1
        {
            // Fixed-width shadow stacks pad absent layers with null.
            id = child(0).ok_or(INVALID)? & !NULLABLE_TYPE_BIT;
            continue;
        }
        return (kind == NominalTypeKind::Struct && prop.accepts_record_layout(count, child))
            .then_some(())
            .ok_or(INVALID);
    }
    Err(INVALID)
}

pub(crate) fn symbol_text(symbols: &[u8], id: u32) -> Option<&str> {
    let pool = SafeBytes(symbols);
    let n = pool.u32_le(0)?;
    if id >= n {
        return None;
    }
    let index =
        ROM_SYMBOL_HEADER_LEN.checked_add((id as usize).checked_mul(ROM_SYMBOL_INDEX_LEN)?)?;
    let start =
        ROM_SYMBOL_HEADER_LEN.checked_add((n as usize).checked_mul(ROM_SYMBOL_INDEX_LEN)?)?;
    let text = SafeBytes(pool.slice(start, pool.u32_le(4)? as usize)?);
    core::str::from_utf8(text.slice(
        pool.u32_le(index)? as usize,
        pool.u32_le(index + 4)? as usize,
    )?)
    .ok()
}

/// Shares native host classification between feature discovery and binding verification.
pub(crate) struct BindingHosts {
    stack: [(usize, Option<u32>); MAX_TREE_DEPTH],
    depth: usize,
}
impl BindingHosts {
    /// Starts outside any node.
    pub(crate) fn new() -> Self {
        Self {
            stack: [(0, None); MAX_TREE_DEPTH],
            depth: 0,
        }
    }
    /// Returns a host symbol only for native property records in preorder.
    pub(crate) fn visit(
        &mut self,
        index: usize,
        record: &RomTreeRecord<'_>,
    ) -> Result<Option<u32>, LoadError> {
        while self.depth > 0 && self.stack.get(self.depth - 1).ok_or(INVALID)?.0 <= index {
            self.depth -= 1;
        }
        if record.tag == RomRecordTag::Node {
            let host = (record.flags & ROM_NODE_COMPONENT == 0).then_some(record.symbol);
            *self.stack.get_mut(self.depth).ok_or(INVALID)? = (record.end, host);
            self.depth += 1;
        } else if matches!(record.tag, RomRecordTag::Actual | RomRecordTag::Property)
            && self.depth > 0
        {
            return Ok(self.stack.get(self.depth - 1).ok_or(INVALID)?.1);
        }
        Ok(None)
    }
}

/// Cross-reference property bindings after the symbol and DAG sections have
/// both been located. Replay the verified preorder using a bounded host stack.
pub(crate) fn verify_template_bindings(
    mut bytes: &[u8],
    count: u32,
    symbols: &[u8],
    dags: &[u8],
    types: &[u8],
) -> Result<(), LoadError> {
    use crate::schema::BuiltinProp;
    let string = |id| symbol_text(symbols, id);
    // Private helper templates can precede their wrapper in the owner table.
    // Track both sides of a root delegation without rescanning a caller per bound.
    let mut delegated = std::collections::BTreeSet::new();
    let mut needs_controller = std::collections::BTreeSet::new();
    take(&mut bytes, 1, ROM_SECTION_HEADER_LEN)?;
    for _ in 0..count {
        let owner = RomOwnerHeader::read(&mut bytes, DagOwnerKind::AppComponent)?;
        let mut records = bytes;
        let mut tree = RomTree::new(&mut bytes, owner.binding_count)?;
        for _ in 0..tree.record_count() {
            tree.read_record()?;
        }
        let bindings = take(&mut bytes, owner.binding_count, ROM_BINDING_LEN)?
            .0
            .as_chunks::<ROM_BINDING_LEN>()
            .0;
        let mut tree = RomTree::new(&mut records, owner.binding_count)?;
        let mut wrapper = None;
        let mut hosts = BindingHosts::new();
        for index in 0..tree.record_count() {
            let r = tree.read_record()?;
            let host = hosts.visit(index, &r)?;
            if r.tag == RomRecordTag::WrapsClause && hosts.depth == 0 {
                wrapper = Some(string(r.symbol).ok_or(INVALID)?);
            }
            if r.tag == RomRecordTag::Node
                && r.flags & ROM_NODE_COMPONENT != 0
                && hosts.depth == 1
                && wrapper.is_some_and(|tag| BuiltinProp::Min.accepts_host(tag))
            {
                let callee = u32::from_le_bytes(*r.payload.first().ok_or(INVALID)?);
                delegated.insert(u16::try_from(callee).map_err(|_| INVALID)?);
            }
            let Some(host) = host else { continue };
            for &reference in r.refs {
                let host = string(host).ok_or(INVALID)?;
                let binding = SafeBytes(
                    bindings
                        .get(u32::from_le_bytes(reference) as usize)
                        .ok_or(INVALID)?,
                );
                let key = string(binding.u32_le(0).ok_or(INVALID)?).ok_or(INVALID)?;
                let Some(prop) = BuiltinProp::from_name(key) else {
                    continue;
                };
                let id = binding.u32_le(4).ok_or(INVALID)? as usize;
                let dag = SafeBytes(dags);
                let n = dag.u32_le(0).ok_or(INVALID)? as usize;
                if id >= n {
                    return Err(INVALID);
                }
                let offset = crate::DAG_HEADER_LEN
                    .checked_add(id.checked_mul(crate::DAG_DESCRIPTOR_LEN).ok_or(INVALID)?)
                    .ok_or(INVALID)?;
                let desc = SafeBytes(
                    dag.slice(offset, crate::DAG_DESCRIPTOR_LEN)
                        .ok_or(INVALID)?,
                );
                let ty = binding.u16_le(10).ok_or(INVALID)?;
                if desc.u16_le(6) != Some(ty)
                    || desc.u16_le(10) != Some(owner.id)
                    || desc.u8_at(8) != Some(0)
                    || binding.u8_at(12) != Some(0)
                {
                    return Err(INVALID);
                }
                verify_record_layout(prop, ty, SafeBytes(types))?;
                let first = desc.u32_le(0).ok_or(INVALID)? as usize;
                let start = n
                    .checked_mul(crate::DAG_DESCRIPTOR_LEN)
                    .and_then(|v| v.checked_add(crate::DAG_HEADER_LEN))
                    .and_then(|v| v.checked_add(first.checked_mul(crate::OP_BYTES)?))
                    .ok_or(INVALID)?;
                let ops = dag
                    .slice(
                        start,
                        usize::from(desc.u16_le(4).ok_or(INVALID)?) * crate::OP_BYTES,
                    )
                    .ok_or(INVALID)?;
                // A delegated root's controller is resolved by the caller at mount.
                if matches!(prop, BuiltinProp::Min | BuiltinProp::Max)
                    && hosts.depth == 1
                    && wrapper.is_none()
                    && !prop.accepts_host(host)
                {
                    needs_controller.insert(owner.id);
                    if !prop.accepts_numeric_bound(ty) {
                        return Err(INVALID);
                    }
                } else if !(prop.accepts_binding(
                    host,
                    wrapper.filter(|_| hosts.depth == 1),
                    ty,
                    ops,
                ) || tree.forwarded_actual(&r) && prop.accepts_forwarded_param(ty, ops))
                {
                    return Err(INVALID);
                }
            }
        }
    }
    needs_controller
        .is_subset(&delegated)
        .then_some(())
        .ok_or(INVALID)
}

/// Replay only when templates reference external scope or protocol rows.
pub(crate) fn verify_template_references(
    mut bytes: &[u8],
    component_count: u32,
    scope_table: Option<&crate::VerifiedStateScopeTable<'_>>,
    wire_table: Option<&crate::VerifiedControllerWireTable<'_>>,
) -> Result<(), LoadError> {
    let mut used = std::collections::BTreeSet::new();
    let header = take(&mut bytes, 1, ROM_SECTION_HEADER_LEN)?;
    let mut siblings = std::collections::BTreeSet::new();
    if let Some(table) = scope_table.filter(|t| t.has_sibling_watches()) {
        for i in 0..table.binding_count() {
            let row = table.binding(i as usize).ok_or(INVALID)?;
            if row.flags & crate::STATE_SCOPE_BINDING_SIBLING != 0 {
                siblings.insert((
                    row.owner_id,
                    row.consumer_record_index as usize,
                    u32::from(row.scope_id),
                ));
            }
        }
    }
    let mut check_owner = |bytes: &mut &[u8]| -> Result<(), LoadError> {
        let owner = RomOwnerHeader::read(bytes, DagOwnerKind::AppComponent)?;
        let mut tree = RomTree::new(bytes, owner.binding_count)?;
        for index in 0..tree.record_count() {
            let record = tree.read_record()?;
            if record.tag == RomRecordTag::WireAttach
                && record.flags == WireAttachment::CUSTOM.to_u16()
            {
                let idx = u32::from_le_bytes(*record.payload.first().ok_or(INVALID)?);
                let row = wire_table
                    .and_then(|table| table.custom_attachment(idx as usize))
                    .ok_or(INVALID)?;
                if row.owner_id != owner.id
                    || row.record_index as usize != index
                    || !used.insert(idx)
                {
                    return Err(INVALID);
                }
            }
            if record.tag == RomRecordTag::StateScope
                && record.flags == ROM_STATE_SCOPE_SIBLING
                && !siblings.remove(&(owner.id, index, record.handle))
            {
                return Err(INVALID);
            }
            if record.tag == RomRecordTag::StateScope
                && (record.flags & ROM_STATE_SCOPE_IMPORTED_CONSUMER) != 0
            {
                let scope_id = u16::try_from(record.handle).map_err(|_| INVALID)?;
                let scope = scope_table
                    .ok_or(INVALID)?
                    .scope(usize::from(scope_id))
                    .ok_or(INVALID)?;
                if (scope.flags & crate::state_scope::STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE) == 0 {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
            }
        }
        take(bytes, owner.binding_count, ROM_BINDING_LEN)?;
        Ok(())
    };
    for _ in 0..component_count {
        check_owner(&mut bytes)?;
    }
    for count_offset in [4, 8] {
        take(
            &mut bytes,
            header.u32_le(count_offset).ok_or(INVALID)? as usize,
            ROM_TEMPLATE_ROW_LEN,
        )?;
    }
    for _ in 0..(header.u32_le(12).ok_or(INVALID)? & !TEMPLATE_WIDE_PSEUDO) {
        check_owner(&mut bytes)?;
    }
    (siblings.is_empty() && bytes.is_empty())
        .then_some(())
        .ok_or(INVALID)
}

fn verify_tree(
    bytes: &mut &[u8],
    binding_count: usize,
    ctx: RomTreeContext,
    limits: &AdmissionLimits,
    summary: &mut TemplateRomSummary,
    valid_root: impl Fn(RomRecordTag) -> bool,
) -> Result<(), LoadError> {
    let mut tree = RomTree::new(bytes, binding_count)?;
    let mut output_slots = [0u64; (u16::MAX as usize + 1) / 64];
    // Preorder tree frame stack: `(tag, end, record_index)`.
    let mut frame_stack: [(RomRecordTag, usize, usize); MAX_TREE_DEPTH] =
        [(RomRecordTag::Arg, 0, 0); MAX_TREE_DEPTH];
    let mut frame_sp: usize = 0;
    // Track enclosing Node subtrees and `@portal` boundaries for same-tree `state_scope` checks.
    let mut node_stack: [NodeFrame; MAX_TREE_DEPTH] = [NodeFrame::default(); MAX_TREE_DEPTH];
    let mut node_sp: usize = 0;
    let mut portal_depth: u16 = 0;
    // Active intra-template `state_scope` providers: `(anchor_end, scope_id, provider_portal_depth)`.
    let mut scope_stack: [(usize, u16, u16); MAX_TREE_DEPTH] = [(0, 0, 0); MAX_TREE_DEPTH];
    let mut scope_sp: usize = 0;

    let is_mod = matches!(ctx, RomTreeContext::ModSkin | RomTreeContext::ModOverride);

    for index in 0..tree.record_count() {
        while let Some(top_idx) = frame_sp.checked_sub(1) {
            let &(_, end, _) = frame_stack.get(top_idx).ok_or(INVALID)?;
            if index < end {
                break;
            }
            frame_sp = top_idx;
        }
        while let Some(top_idx) = node_sp.checked_sub(1) {
            let top = *node_stack.get(top_idx).ok_or(INVALID)?;
            if index < top.end {
                break;
            }
            if top.is_portal {
                portal_depth = portal_depth.saturating_sub(1);
            }
            node_sp = top_idx;
        }
        while let Some(top_idx) = scope_sp.checked_sub(1) {
            let &(end, _, _) = scope_stack.get(top_idx).ok_or(INVALID)?;
            if index < end {
                break;
            }
            scope_sp = top_idx;
        }

        let parent_frame = frame_sp
            .checked_sub(1)
            .and_then(|top_idx| frame_stack.get(top_idx))
            .copied();
        let grandparent_frame = frame_sp
            .checked_sub(2)
            .and_then(|gp_idx| frame_stack.get(gp_idx))
            .copied();

        let record = tree.read_record()?;
        if index == 0 && !valid_root(record.tag) {
            return Err(INVALID);
        }

        // Strict context isolation (`P0-1`, `P1-1`):
        // - Mods forbid `Node`, `WireAttach`, `StateScope`, `ThemePatch`, and `ROM_DIRECTIVE_PORTAL` (`E610`).
        // - `AppSkin` (`0x09`) also forbids template-only structural records (`E608`).
        let is_template_only_tag = matches!(
            record.tag,
            RomRecordTag::Node
                | RomRecordTag::WireAttach
                | RomRecordTag::StateScope
                | RomRecordTag::ThemePatch
        );
        let is_portal_directive = matches!(
            record.tag,
            RomRecordTag::Directive | RomRecordTag::DirectiveAttachment
        ) && (record.flags & ROM_DIRECTIVE_PORTAL) != 0;

        if is_mod && record.tag == RomRecordTag::EmitOp {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }

        if is_template_only_tag || is_portal_directive {
            if is_mod {
                return Err(LoadError::ModForbiddenBinarySection);
            }
            if ctx != RomTreeContext::AppTemplate {
                return Err(INVALID);
            }
        }

        // Mark enclosing Node frame as having entered body/child/scope records so late `@portal`
        // directives cannot retroactively reclassify earlier scopes or children (`P0-2`).
        if let Some(top_idx) = node_sp.checked_sub(1)
            && matches!(
                record.tag,
                RomRecordTag::Node
                    | RomRecordTag::NodeBody
                    | RomRecordTag::StateScope
                    | RomRecordTag::IfNode
                    | RomRecordTag::ElseNode
                    | RomRecordTag::MatchNode
                    | RomRecordTag::NodeArm
                    | RomRecordTag::ForNode
                    | RomRecordTag::Slot
                    | RomRecordTag::FillSlot
                    | RomRecordTag::WhenBlock
            )
        {
            let top = node_stack.get_mut(top_idx).ok_or(INVALID)?;
            top.body_or_scope_seen = true;
        }

        match record.tag {
            RomRecordTag::Node => {
                let slot = node_stack
                    .get_mut(node_sp)
                    .ok_or(LoadError::QuotaExceededFailClosed)?;
                *slot = NodeFrame {
                    record_index: index,
                    end: record.end,
                    is_portal: false,
                    body_or_scope_seen: false,
                };
                node_sp += 1;
            }
            RomRecordTag::Directive | RomRecordTag::DirectiveAttachment
                if (record.flags & ROM_DIRECTIVE_PORTAL) != 0 =>
            {
                // Canonical `@portal` directive MUST attach directly to the current `Node` (or its
                // `Actuals`) and precede any `StateScope`, `NodeBody`, or child `Node` (`P0-2`).
                let top_idx = node_sp.checked_sub(1).ok_or(INVALID)?;
                let top = node_stack.get_mut(top_idx).ok_or(INVALID)?;
                let attached_to_top_node = match parent_frame {
                    Some((RomRecordTag::Node, _, rec_idx)) => rec_idx == top.record_index,
                    Some((RomRecordTag::Actuals, _, _)) => matches!(
                        grandparent_frame,
                        Some((RomRecordTag::Node, _, rec_idx)) if rec_idx == top.record_index
                    ),
                    _ => false,
                };
                if !attached_to_top_node || top.body_or_scope_seen {
                    return Err(INVALID);
                }
                if !top.is_portal {
                    top.is_portal = true;
                    portal_depth = portal_depth.checked_add(1).ok_or(INVALID)?;
                }
            }
            RomRecordTag::FillSlot if !record.payload.is_empty() => {
                if ctx != RomTreeContext::AppTemplate
                    || record.refs.len() != 1
                    || record.payload.len() != 1
                {
                    return Err(INVALID);
                }
                summary.features |= crate::ABI_FEAT_GUARDED_FILL;
            }
            RomRecordTag::SlotHeadArg if !record.payload.is_empty() => {
                if ctx != RomTreeContext::AppTemplate || !record.refs.is_empty() {
                    return Err(INVALID);
                }
                let word = u32::from_le_bytes(*record.payload.first().ok_or(INVALID)?);
                let wire =
                    WireAttachment::from_present_u16(u16::try_from(word).map_err(|_| INVALID)?)?;
                if record.payload.len() != 1 + usize::from(wire.is_custom()) {
                    return Err(INVALID);
                }
                summary.features |= crate::ABI_FEAT_WIRED_SLOT;
            }
            RomRecordTag::RootSpread => {
                if record.flags & !crate::CAP_CONTROL != 0 {
                    return Err(INVALID);
                }
                summary.features |= layout_capability_abi_feature(record.flags);
            }
            RomRecordTag::WireAttach => {
                let wire = WireAttachment::from_present_u16(record.flags)?;
                if record.end != index + 1
                    || record.symbol != 0
                    || record.handle != 0
                    || !record.refs.is_empty()
                {
                    return Err(INVALID);
                }
                let edges = if wire.is_custom() {
                    if !matches!(ctx, RomTreeContext::AppTemplate) {
                        return Err(INVALID);
                    }
                    // Custom edges are indexed by their source node in the wire table.
                    let [word] = record.payload else {
                        return Err(INVALID);
                    };
                    let idx = u32::from_le_bytes(*word);
                    summary.max_custom_wire_index = summary.max_custom_wire_index.max(Some(idx));
                    summary.custom_wire_record_count = summary
                        .custom_wire_record_count
                        .checked_add(1)
                        .ok_or(INVALID)?;
                    summary.features |= crate::ABI_FEAT_CUSTOM_WIRE_PROTOCOLS;
                    &[]
                } else {
                    record.payload
                };
                if edges.len() > 1 {
                    return Err(INVALID);
                }
                if let Some(&edge_word) = edges.first() {
                    let edge_idx = u32::from_le_bytes(edge_word);
                    summary.max_wire_sparse_edge_index = Some(
                        summary
                            .max_wire_sparse_edge_index
                            .map_or(edge_idx, |prev| prev.max(edge_idx)),
                    );
                }
                summary.wire_record_count = summary
                    .wire_record_count
                    .checked_add(1)
                    .ok_or(LoadError::QuotaExceededFailClosed)?;
                if summary.wire_record_count > limits.max_wire_attachments {
                    return Err(LoadError::QuotaExceededFailClosed);
                }
            }
            RomRecordTag::StateScope => {
                if record.end != index + 1
                    || !record.refs.is_empty()
                    || !record.payload.is_empty()
                    || (record.flags & !ROM_STATE_SCOPE_FLAGS) != 0
                    || (record.flags & ROM_STATE_SCOPE_FLAGS).count_ones() != 1
                {
                    return Err(INVALID);
                }
                let scope_id = u16::try_from(record.handle).map_err(|_| INVALID)?;
                if scope_id >= limits.max_state_scopes {
                    return Err(LoadError::QuotaExceededFailClosed);
                }
                let top_node = node_sp
                    .checked_sub(1)
                    .and_then(|top_idx| node_stack.get(top_idx))
                    .copied()
                    .ok_or(INVALID)?;

                if record.flags & ROM_STATE_SCOPE_PROVIDER != 0 {
                    // `PROVIDER` MUST attach directly to its owning `Node` (rejecting floating
                    // component-root scopes and cross-branch `IfNode`/`ElseNode` leaks, `P0-2`).
                    let direct_node_child = matches!(
                        parent_frame,
                        Some((RomRecordTag::Node, _, rec_idx)) if rec_idx == top_node.record_index
                    );
                    if !direct_node_child {
                        return Err(INVALID);
                    }
                    summary.state_scope_provider_count = summary
                        .state_scope_provider_count
                        .checked_add(1)
                        .ok_or(LoadError::QuotaExceededFailClosed)?;
                    if summary.state_scope_provider_count > u32::from(limits.max_state_scopes) {
                        return Err(LoadError::QuotaExceededFailClosed);
                    }
                    let active = scope_stack.get(..scope_sp).ok_or(INVALID)?;
                    if active.iter().any(|&(_, id, _)| id == scope_id) {
                        return Err(INVALID);
                    }
                    let slot = scope_stack
                        .get_mut(scope_sp)
                        .ok_or(LoadError::QuotaExceededFailClosed)?;
                    *slot = (top_node.end, scope_id, portal_depth);
                    scope_sp += 1;
                } else {
                    summary.state_scope_consumer_count = summary
                        .state_scope_consumer_count
                        .checked_add(1)
                        .ok_or(LoadError::QuotaExceededFailClosed)?;
                    if summary.state_scope_consumer_count > limits.max_state_scope_bindings {
                        return Err(LoadError::QuotaExceededFailClosed);
                    }
                    if record.flags == ROM_STATE_SCOPE_SIBLING {
                        summary.features |= crate::ABI_FEAT_SIBLING_WATCH;
                    }
                    if record.flags & (ROM_STATE_SCOPE_CONSUMER | ROM_STATE_SCOPE_SIBLING) != 0 {
                        let active = scope_stack.get(..scope_sp).ok_or(INVALID)?;
                        let Some(&(_, _, provider_portal_depth)) =
                            active.iter().rev().find(|&&(_, id, _)| id == scope_id)
                        else {
                            // Dangling scope reference (no active ancestor provider).
                            return Err(INVALID);
                        };
                        if provider_portal_depth != portal_depth {
                            // Crossing a `@portal` boundary is strictly forbidden (`G10`).
                            return Err(LoadError::ModPolicyOrBoundsViolation);
                        }
                    } else {
                        // Cross-component `state_scope` consumer: cannot sit inside a `@portal`
                        // subtree and must resolve to an exported scope in `0x10 StateScopeTable`.
                        if portal_depth != 0 {
                            return Err(LoadError::ModPolicyOrBoundsViolation);
                        }
                        summary.imported_scope_count = summary
                            .imported_scope_count
                            .checked_add(1)
                            .ok_or(LoadError::QuotaExceededFailClosed)?;
                        summary.max_imported_scope_id = Some(
                            summary
                                .max_imported_scope_id
                                .map_or(scope_id, |prev| prev.max(scope_id)),
                        );
                    }
                }
            }
            RomRecordTag::ThemePatch => {
                // Leaf record (`P1-2`): pure-static `@theme(patch:)` with zero dynamic refs/payload;
                // `handle` is non-zero `ThemeContextId`.
                if record.end != index + 1
                    || record.symbol != 0
                    || record.flags != 0
                    || !record.refs.is_empty()
                    || !record.payload.is_empty()
                {
                    return Err(INVALID);
                }
                let ctx_id = u16::try_from(record.handle).map_err(|_| INVALID)?;
                if ctx_id == 0 {
                    return Err(INVALID);
                }
                if u32::from(ctx_id) > limits.max_theme_patch_contexts {
                    return Err(LoadError::QuotaExceededFailClosed);
                }
                summary.max_theme_patch_context_id = Some(
                    summary
                        .max_theme_patch_context_id
                        .map_or(ctx_id, |prev| prev.max(ctx_id)),
                );
            }
            RomRecordTag::ForNode if record.payload.len() != ROM_FOR_NODE_WORDS => {
                return Err(INVALID);
            }
            RomRecordTag::State
                if !record.refs.is_empty() && !matches!(record.payload, [] | [[_, _, 0, 0]]) =>
            {
                return Err(INVALID);
            }
            _ => {}
        }

        let frame_slot = frame_stack
            .get_mut(frame_sp)
            .ok_or(LoadError::QuotaExceededFailClosed)?;
        *frame_slot = (record.tag, record.end, index);
        frame_sp += 1;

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
        if row.u8_at(12) != Some(0)
            || pool > ROM_BINDING_MAX_POOL
            || row.u16_le(14) != Some(0)
            || (pool == 0 && row.u32_le(16) != Some(0))
        {
            return Err(INVALID);
        }
    }
    Ok(())
}

/// Timing and phase fields shared by the two v1 motion track tables.
#[derive(Debug, Clone, Copy)]
pub struct RomMotionTiming {
    /// Finite track duration in milliseconds.
    pub duration_ms: f32,
    /// Finite start delay in milliseconds.
    pub delay_ms: f32,
    /// Finite repeat count, with infinite playback encoded separately.
    pub iterations: f32,
    /// Playback phase, direction, fill and motion policy bits.
    pub flags: u16,
}

impl RomMotionTiming {
    /// Checks timing, flag combinations and reserved fields in one track.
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

/// Widened 20-byte specialized skin LUT header supporting full 32-bit [`PseudoStateMask`] (`G08`/`G13`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SkinLutHeader {
    /// Local owner of this lookup table.
    pub owner: u16,
    /// Number of parameter variants before pseudo-state expansion.
    pub variants: u16,
    /// Number of skin input parameters.
    pub param_count: u16,
    /// Number of encoded lookup rows.
    pub row_count: u16,
    /// Lookup entries subject to the skin admission budget.
    pub entry_count: u16,
    /// Reserved header bits, zero in ABI v1.
    pub flags: u16,
    /// Pseudo-states contributing to the lookup key.
    pub pseudo_mask: PseudoStateMask,
    /// Identifier of the skin lookup table.
    pub id: u32,
}

impl SkinLutHeader {
    /// Configures a wide skin LUT header from `Default`.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Decodes a 20-byte wide skin LUT header, rejecting reserved pseudo-state bits and non-zero flags.
    pub fn decode_20b(raw: &[u8]) -> Result<Self, LoadError> {
        if raw.len() != SKIN_LUT_WIDE_HEADER_LEN {
            return Err(INVALID);
        }
        let r = SafeBytes(raw);
        let owner = r.u16_le(0).ok_or(INVALID)?;
        let variants = r.u16_le(2).ok_or(INVALID)?;
        let param_count = r.u16_le(4).ok_or(INVALID)?;
        let row_count = r.u16_le(6).ok_or(INVALID)?;
        let entry_count = r.u16_le(8).ok_or(INVALID)?;
        let flags = r.u16_le(10).ok_or(INVALID)?;
        let pseudo_mask = PseudoStateMask::from_raw(r.u32_le(12).ok_or(INVALID)?)?;
        let id = r.u32_le(16).ok_or(INVALID)?;
        if flags != 0 {
            return Err(INVALID);
        }
        Ok(Self {
            owner,
            variants,
            param_count,
            row_count,
            entry_count,
            flags,
            pseudo_mask,
            id,
        })
    }

    /// Encodes this 20-byte wide skin LUT header into little-endian bytes.
    pub fn encode_20b(&self) -> [u8; SKIN_LUT_WIDE_HEADER_LEN] {
        let [b0, b1] = self.owner.to_le_bytes();
        let [b2, b3] = self.variants.to_le_bytes();
        let [b4, b5] = self.param_count.to_le_bytes();
        let [b6, b7] = self.row_count.to_le_bytes();
        let [b8, b9] = self.entry_count.to_le_bytes();
        let [b10, b11] = self.flags.to_le_bytes();
        let [b12, b13, b14, b15] = self.pseudo_mask.to_le_bytes();
        let [b16, b17, b18, b19] = self.id.to_le_bytes();
        [
            b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15, b16, b17, b18,
            b19,
        ]
    }
}

/// Verifies one standalone widened 20-byte-header specialized skin LUT record (`G08`/`G13`).
pub fn verify_specialized_skin_lut(
    mut bytes: &[u8],
    limits: &AdmissionLimits,
) -> Result<SkinLutHeader, LoadError> {
    let header_bytes = take(&mut bytes, 1, SKIN_LUT_WIDE_HEADER_LEN)?;
    let header = SkinLutHeader::decode_20b(header_bytes.0)?;
    verify_skin_lut_body(
        &mut bytes,
        header.variants,
        header.param_count,
        header.row_count,
        header.entry_count,
        header.pseudo_mask,
        limits,
    )?;
    bytes.is_empty().then_some(header).ok_or(INVALID)
}

/// Widened 12-byte `ModOverrides` guard bucket carrying 32-bit `required` and `forbidden` masks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ModOverrideGuard {
    /// States that must all be set to match the guard.
    pub required: PseudoStateMask,
    /// States that must all be clear to match the guard.
    pub forbidden: PseudoStateMask,
    /// Expression program selected by this guard.
    pub dag: u32,
}

impl ModOverrideGuard {
    /// Creates a validated wide Mod override guard bucket.
    #[inline]
    pub const fn new(required: PseudoStateMask, forbidden: PseudoStateMask, dag: u32) -> Self {
        Self {
            required,
            forbidden,
            dag,
        }
    }

    /// Decodes a 12-byte wide Mod override guard, rejecting reserved bits (`24..=31`).
    pub fn decode_12b(raw: &[u8]) -> Result<Self, LoadError> {
        if raw.len() != MOD_OVERRIDE_GUARD_WIDE_LEN {
            return Err(INVALID);
        }
        let r = SafeBytes(raw);
        let required = PseudoStateMask::from_raw(r.u32_le(0).ok_or(INVALID)?)?;
        let forbidden = PseudoStateMask::from_raw(r.u32_le(4).ok_or(INVALID)?)?;
        let dag = r.u32_le(8).ok_or(INVALID)?;
        Ok(Self {
            required,
            forbidden,
            dag,
        })
    }

    /// Encodes this 12-byte wide Mod override guard into little-endian bytes.
    pub fn encode_12b(&self) -> [u8; MOD_OVERRIDE_GUARD_WIDE_LEN] {
        let [b0, b1, b2, b3] = self.required.to_le_bytes();
        let [b4, b5, b6, b7] = self.forbidden.to_le_bytes();
        let [b8, b9, b10, b11] = self.dag.to_le_bytes();
        [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11]
    }
}

fn verify_skin_lut_body(
    bytes: &mut &[u8],
    variants: u16,
    param_count: u16,
    row_count: u16,
    entry_count: u16,
    pseudo_mask: PseudoStateMask,
    limits: &AdmissionLimits,
) -> Result<(), LoadError> {
    check_skin_lut_budget(variants, entry_count, pseudo_mask, limits)?;
    if row_count == 0 || row_count > entry_count {
        return Err(INVALID);
    }
    let params = take(bytes, usize::from(param_count), SKIN_LUT_PARAM_LEN)?;
    let mut product: u16 = 1;
    for param in params.0.as_chunks::<SKIN_LUT_PARAM_LEN>().0 {
        let pr = SafeBytes(param);
        let cases = pr.u16_le(4).ok_or(INVALID)?;
        if cases == 0 || !pr.is_all_zero(6, 8) {
            return Err(INVALID);
        }
        product = product
            .checked_mul(cases)
            .filter(|&n| n <= variants)
            .ok_or(INVALID)?;
    }
    if product != variants {
        return Err(INVALID);
    }
    for _ in 0..row_count {
        let row = take(bytes, 1, ROM_WORD_LEN)?;
        let guards = take(
            bytes,
            row.u32_le(0).ok_or(INVALID)? as usize,
            SKIN_LUT_GUARD_LEN,
        )?;
        for guard in guards.0.as_chunks::<SKIN_LUT_GUARD_LEN>().0 {
            let eval = SafeBytes(guard).u32_le(4).ok_or(INVALID)?;
            if eval > 1 {
                return Err(INVALID);
            }
        }
    }
    let entries = take(bytes, usize::from(entry_count), SKIN_LUT_ENTRY_LEN)?;
    for entry in entries.0.as_chunks::<SKIN_LUT_ENTRY_LEN>().0 {
        if u16::from_le_bytes(*entry) >= row_count {
            return Err(INVALID);
        }
    }
    Ok(())
}

pub(crate) fn verify_skin_and_keyframes(
    mut bytes: &[u8],
    owner_count: u32,
    role: BundleRole,
    limits: &AdmissionLimits,
) -> Result<(), LoadError> {
    let header = take(&mut bytes, 1, ROM_SECTION_HEADER_LEN)?;
    if header.u32_le(0) != Some(owner_count) {
        return Err(INVALID);
    }
    let (kind, ctx) = match role {
        BundleRole::App => (DagOwnerKind::AppSkin, RomTreeContext::AppSkin),
        BundleRole::Mod => (DagOwnerKind::ModSkin, RomTreeContext::ModSkin),
    };
    let mut summary = TemplateRomSummary::default();
    for _ in 0..owner_count {
        let owner = RomOwnerHeader::read(&mut bytes, kind)?;
        verify_tree(
            &mut bytes,
            owner.binding_count,
            ctx,
            limits,
            &mut summary,
            |_| true,
        )?;
    }
    verify_tracks(&mut bytes, header.u32_le(4).ok_or(INVALID)? as usize, role)?;
    let keyframe_points = take(
        &mut bytes,
        header.u32_le(8).ok_or(INVALID)? as usize,
        ROM_KEYFRAME_POINT_LEN,
    )?;
    if role == BundleRole::Mod {
        for raw in keyframe_points.0.as_chunks::<ROM_KEYFRAME_POINT_LEN>().0 {
            if SafeBytes(raw).u16_le(2) != Some(0) {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
        }
    }
    let raw_lut_word = header.u32_le(12).ok_or(INVALID)?;
    let wide_luts = (raw_lut_word & SKIN_AND_KEYFRAME_WIDE_LUT_BIT) != 0;
    let lut_count = raw_lut_word & !SKIN_AND_KEYFRAME_WIDE_LUT_BIT;
    if wide_luts && lut_count == 0 {
        return Err(INVALID);
    }
    for _ in 0..lut_count {
        if wide_luts {
            let hdr_bytes = take(&mut bytes, 1, SKIN_LUT_WIDE_HEADER_LEN)?;
            let hdr = SkinLutHeader::decode_20b(hdr_bytes.0)?;
            verify_skin_lut_body(
                &mut bytes,
                hdr.variants,
                hdr.param_count,
                hdr.row_count,
                hdr.entry_count,
                hdr.pseudo_mask,
                limits,
            )?;
        } else {
            let lut = take(&mut bytes, 1, SKIN_LUT_HEADER_LEN)?;
            let pseudo_mask = PseudoStateMask::from_raw(u32::from(lut.u16_le(2).ok_or(INVALID)?))?;
            let variants = lut.u16_le(4).ok_or(INVALID)?;
            let param_count = lut.u16_le(6).ok_or(INVALID)?;
            let row_count = lut.u16_le(8).ok_or(INVALID)?;
            let entry_count = lut.u16_le(10).ok_or(INVALID)?;
            verify_skin_lut_body(
                &mut bytes,
                variants,
                param_count,
                row_count,
                entry_count,
                pseudo_mask,
                limits,
            )?;
        }
    }
    bytes.is_empty().then_some(()).ok_or(INVALID)
}

pub(crate) fn verify_mod_overrides(
    mut bytes: &[u8],
    part_count: u32,
    limits: &AdmissionLimits,
) -> Result<(), LoadError> {
    let header = take(&mut bytes, 1, ROM_SECTION_HEADER_LEN)?;
    let flags = header.u32_le(4).ok_or(INVALID)?;
    if header.u32_le(0) != Some(part_count)
        || (flags & !MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK) != 0
        || !header.is_all_zero(8, 16)
    {
        return Err(INVALID);
    }
    let wide_guards = (flags & MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK) != 0;
    if wide_guards && part_count == 0 {
        return Err(INVALID);
    }
    let mut summary = TemplateRomSummary::default();
    for _ in 0..part_count {
        let part = take(&mut bytes, 1, MOD_OVERRIDE_PART_LEN)?;
        if u16::from(part.u8_at(16).ok_or(INVALID)?) & !crate::MOD_ALLOWED_CAPS != 0 {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        let peak = part.u8_at(17).ok_or(INVALID)?;
        let bucket_count = part.u32_le(20).ok_or(INVALID)? as usize;
        let binding_count = part.u32_le(24).ok_or(INVALID)? as usize;
        let track_count = part.u32_le(28).ok_or(INVALID)? as usize;
        if peak > 4 || usize::from(peak) > track_count || (track_count != 0 && peak == 0) {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        if wide_guards {
            let buckets = take(&mut bytes, bucket_count, MOD_OVERRIDE_GUARD_WIDE_LEN)?;
            for bucket in buckets.0.as_chunks::<MOD_OVERRIDE_GUARD_WIDE_LEN>().0 {
                ModOverrideGuard::decode_12b(bucket)?;
            }
        } else {
            take(&mut bytes, bucket_count, MOD_OVERRIDE_GUARD_LEN)?;
        }
        verify_tracks(&mut bytes, track_count, BundleRole::Mod)?;
        verify_tree(
            &mut bytes,
            binding_count,
            RomTreeContext::ModOverride,
            limits,
            &mut summary,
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

impl crate::schema::AnimProp {
    /// Whether this channel writes spatial state reserved by a layout FLIP.
    pub const fn conflicts_with_flip(self) -> bool {
        match self {
            Self::Opacity
            | Self::Bg
            | Self::Color
            | Self::BorderColor
            | Self::Tint
            | Self::BoxShadow => false,
            Self::Transform
            | Self::X
            | Self::Y
            | Self::Rotate
            | Self::Scale
            | Self::ScaleX
            | Self::ScaleY
            | Self::Pivot
            | Self::OriginX
            | Self::SkewX
            | Self::SkewY
            | Self::RotateX
            | Self::RotateY
            | Self::Perspective
            | Self::OriginY => true,
        }
    }
}

/// Rejects a second spatial writer on the same FLIP target during ROM linking.
pub fn verify_flip_channel(prop: crate::schema::AnimProp) -> Result<(), LoadError> {
    if prop.conflicts_with_flip() {
        Err(INVALID)
    } else {
        Ok(())
    }
}

#[test]
fn flip_channels_are_independent_of_track_timing() {
    for &prop in crate::schema::AnimProp::ALL {
        let paint = matches!(
            prop.as_str(),
            "opacity" | "bg" | "border_color" | "tint" | "box_shadow" | "color"
        );
        assert_eq!(verify_flip_channel(prop).is_ok(), paint, "{prop:?}");
    }
}
