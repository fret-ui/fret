use core::fmt::{self, Write};
use std::sync::Arc;

use fret_core::{
    KeyChord, ShortcutPlatform, UiTree,
    runtime::{FrameScratchBytes, StrRef},
    value::UiValue,
};
use fret_loader::*;
use smallvec::SmallVec;

use super::value::{Payload, Read, Scope, ValueRef, is_nullable};
use super::{MAX_DAG_LEN, Operands, Register, Source, ValSlot, VmFault, VmResult};

pub(in crate::runtime) trait ResolveText {
    fn resolve_str<'a>(&'a self, rom: &'a [u8], text: StrRef) -> Option<&'a str>;
}

impl ResolveText for UiTree {
    fn resolve_str<'a>(&'a self, rom: &'a [u8], text: StrRef) -> Option<&'a str> {
        self.resolve_str(rom, text)
    }
}

pub(in crate::runtime) enum Scratch<'a> {
    Live(&'a mut UiTree),
    Detached(&'a UiTree, &'a mut FrameScratchBytes),
}

impl Scratch<'_> {
    pub(in crate::runtime) fn tree(&self) -> &UiTree {
        match self {
            Self::Live(tree) => tree,
            Self::Detached(tree, _) => tree,
        }
    }

    pub(in crate::runtime) fn live(&mut self) -> Option<&mut UiTree> {
        match self {
            Self::Live(tree) => Some(tree),
            Self::Detached(..) => None,
        }
    }

    fn push_str(&mut self, text: &str) -> Option<StrRef> {
        match self {
            Self::Live(tree) => tree.push_scratch_str(text),
            Self::Detached(_, bytes) => bytes.push_str(text),
        }
    }

    fn format(&mut self, args: fmt::Arguments<'_>) -> Option<StrRef> {
        match self {
            Self::Live(tree) => tree.format_into_scratch(args),
            Self::Detached(_, bytes) => bytes.write_fmt(args),
        }
    }
}

impl ResolveText for Scratch<'_> {
    fn resolve_str<'a>(&'a self, rom: &'a [u8], text: StrRef) -> Option<&'a str> {
        match self {
            Self::Live(tree) => tree.resolve_str(rom, text),
            Self::Detached(_, bytes) => bytes.resolve(rom, text),
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::runtime) enum Text<'a> {
    Borrowed(&'a str),
    Shared(&'a Arc<str>),
    Ref(StrRef),
    InlineBorrowed { text: &'a str, slot: u64 },
    InlineShared { text: &'a Arc<str>, slot: u64 },
    InlineRef { text: StrRef, slot: u64 },
}

impl fmt::Debug for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Text").finish_non_exhaustive()
    }
}

impl<'a> Text<'a> {
    pub(super) fn len(self) -> usize {
        match self {
            Self::Borrowed(text) | Self::InlineBorrowed { text, .. } => text.len(),
            Self::Shared(text) | Self::InlineShared { text, .. } => text.len(),
            Self::Ref(text) | Self::InlineRef { text, .. } => text.len as usize,
        }
    }

    pub(in crate::runtime) fn resolve<'t>(
        self,
        text: &'t (impl ResolveText + ?Sized),
        rom: &'t [u8],
    ) -> Option<&'t str>
    where
        'a: 't,
    {
        match self {
            Self::Borrowed(text) | Self::InlineBorrowed { text, .. } => Some(text),
            Self::Shared(text) | Self::InlineShared { text, .. } => Some(text),
            Self::Ref(reference)
            | Self::InlineRef {
                text: reference, ..
            } => text.resolve_str(rom, reference),
        }
    }

    pub(in crate::runtime) fn inline_slot(self) -> Option<u64> {
        match self {
            Self::InlineBorrowed { slot, .. }
            | Self::InlineShared { slot, .. }
            | Self::InlineRef { slot, .. } => Some(slot),
            Self::Borrowed(_) | Self::Shared(_) | Self::Ref(_) => None,
        }
    }

    pub(super) fn with_inline_slot(self, slot: u64) -> Self {
        match self {
            Self::Borrowed(text) | Self::InlineBorrowed { text, .. } => {
                Self::InlineBorrowed { text, slot }
            }
            Self::Shared(text) | Self::InlineShared { text, .. } => {
                Self::InlineShared { text, slot }
            }
            Self::Ref(text) | Self::InlineRef { text, .. } => Self::InlineRef { text, slot },
        }
    }
}

/// A localization request using the compiler's ordered argument and inline records.
#[derive(Debug, Clone, Copy)]
pub(in crate::runtime) struct LocaleRequest<'a> {
    pub(in crate::runtime) source: Source,
    pub(in crate::runtime) key: u16,
    pub(in crate::runtime) args: Option<ValueRef<'a>>,
    pub(in crate::runtime) inline: Option<ValueRef<'a>>,
}

/// Selects the result assembled by the scratch writer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) enum Localized {
    Text,
    Rich,
    Prompt([f32; 2]),
}

#[derive(Clone, Copy)]
pub(super) enum Piece {
    Text(StrRef),
    Inline {
        record: Register,
        ordinal: u16,
        occurrence: u16,
        len: usize,
    },
}

impl Piece {
    pub(super) const EMPTY: Self = Self::Text(StrRef { offset: 0, len: 0 });
}

/// A writer for one formatting or localization operation.
/// Text is appended to the current frame and inline placements retain register references.
pub(in crate::runtime) struct TextScratch<'a, 'tree> {
    tree: &'a mut Scratch<'tree>,
    rom: &'a [u8],
    text: Option<StrRef>,
    pieces: &'a mut [Piece],
    used: usize,
    inline: Option<Register>,
    bytes_left: Option<usize>,
    failed: bool,
}

impl fmt::Debug for TextScratch<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextScratch").finish_non_exhaustive()
    }
}

impl<'a, 'tree> TextScratch<'a, 'tree> {
    fn new(
        tree: &'a mut Scratch<'tree>,
        scope: Scope<'a>,
        pieces: &'a mut [Piece],
        inline: Option<Register>,
    ) -> Self {
        Self {
            tree,
            rom: scope.bundle.text_bytes(),
            text: None,
            pieces,
            used: 0,
            inline,
            bytes_left: scope
                .inputs
                .sandbox_limits()
                .map(|limits| limits.max_string_bytes),
            failed: false,
        }
    }

    pub(in crate::runtime) fn resolve<'s>(&'s self, text: Text<'s>) -> Option<&'s str> {
        text.resolve(self.tree, self.rom)
    }

    pub(in crate::runtime) fn prompt_profile(
        &self,
        seat: fret_core::SeatId,
    ) -> (&'static str, bool) {
        let tree = self.tree.tree();
        let family = tree.controller_glyph_family_for_seat(seat).as_str();
        let engaged = tree.focused_for_seat(seat).is_some_and(|node| {
            tree.pseudo_state(node)
                .contains(fret_core::PseudoState::ENGAGED)
        });
        (family, engaged)
    }

    pub(in crate::runtime) fn push_text(&mut self, text: Text<'_>) -> fmt::Result {
        self.spend(text.len())?;
        let result = match text {
            Text::Borrowed(text) | Text::InlineBorrowed { text, .. } => self.tree.push_str(text),
            Text::Shared(text) | Text::InlineShared { text, .. } => self.tree.push_str(text),
            Text::Ref(text) | Text::InlineRef { text, .. } if !text.is_scratch() => {
                let start = text.byte_offset();
                start
                    .checked_add(text.len as usize)
                    .and_then(|end| self.rom.get(start..end))
                    .and_then(|bytes| core::str::from_utf8(bytes).ok())
                    .and_then(|text| self.tree.push_str(text))
            }
            Text::Ref(text) | Text::InlineRef { text, .. } => self.copy_scratch(text),
        };
        self.append(result)
    }

    fn spend(&mut self, bytes: usize) -> fmt::Result {
        if let Some(left) = &mut self.bytes_left {
            let Some(remaining) = left.checked_sub(bytes) else {
                self.failed = true;
                return Err(fmt::Error);
            };
            *left = remaining;
        }
        Ok(())
    }

    pub(in crate::runtime) fn push_inline(&mut self, ordinal: u16) -> fmt::Result {
        let Some(record) = self.inline else {
            self.failed = true;
            return Err(fmt::Error);
        };
        self.flush_text()?;
        let Some(prefix) = self.pieces.get(..self.used) else {
            self.failed = true;
            return Err(fmt::Error);
        };
        let occurrence = prefix
            .iter()
            .filter(
                |piece| matches!(piece, Piece::Inline { ordinal: seen, .. } if *seen == ordinal),
            )
            .count();
        let Ok(occurrence) = u16::try_from(occurrence) else {
            self.failed = true;
            return Err(fmt::Error);
        };
        self.push_piece(Piece::Inline {
            record,
            ordinal,
            occurrence,
            len: 0,
        })
    }

    fn copy_scratch(&mut self, text: StrRef) -> Option<StrRef> {
        self.tree.resolve_str(self.rom, text)?;
        let start = self.tree.push_str("")?;
        // Reuse the prefix at the current end. Older references are copied in UTF-8 chunks.
        if self.text.is_none()
            && text.byte_offset().checked_add(text.len as usize)? == start.byte_offset()
        {
            return Some(text);
        }
        let len = text.len as usize;
        let mut copied = 0usize;
        let mut buffer = [0u8; 256];
        while copied < len {
            let offset = u32::try_from(text.byte_offset().checked_add(copied)?).ok()?;
            let mut bytes = (len - copied).min(buffer.len());
            loop {
                let chunk = StrRef::from_scratch(offset, bytes as u32)?;
                if let Some(part) = self.tree.resolve_str(self.rom, chunk) {
                    buffer.get_mut(..bytes)?.copy_from_slice(part.as_bytes());
                    break;
                }
                bytes = bytes.checked_sub(1).filter(|&len| len > 0)?;
            }
            let part = core::str::from_utf8(buffer.get(..bytes)?).ok()?;
            self.tree.push_str(part)?;
            copied += bytes;
        }
        StrRef::from_scratch(u32::try_from(start.byte_offset()).ok()?, text.len)
    }

    fn append(&mut self, next: Option<StrRef>) -> fmt::Result {
        let update = || {
            let next = next?;
            let Some(current) = self.text else {
                return Some(next);
            };
            if current.byte_offset().checked_add(current.len as usize)? != next.byte_offset() {
                return None;
            }
            StrRef::from_scratch(
                u32::try_from(current.byte_offset()).ok()?,
                current.len.checked_add(next.len)?,
            )
        };
        if let Some(text) = update() {
            self.text = Some(text);
            Ok(())
        } else {
            self.failed = true;
            Err(fmt::Error)
        }
    }

    fn push_piece(&mut self, piece: Piece) -> fmt::Result {
        let Some(slot) = self.pieces.get_mut(self.used) else {
            self.failed = true;
            return Err(fmt::Error);
        };
        *slot = piece;
        self.used += 1;
        Ok(())
    }

    fn flush_text(&mut self) -> fmt::Result {
        if let Some(text) = self.text.take().filter(|text| text.len > 0) {
            self.push_piece(Piece::Text(text))?;
        }
        Ok(())
    }

    fn finish_text(self) -> VmResult<StrRef> {
        if self.failed || self.used != 0 {
            return Err(VmFault::Scratch);
        }
        self.text
            .or_else(|| self.tree.push_str(""))
            .ok_or(VmFault::Scratch)
    }
}

impl Write for TextScratch<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.spend(text.len())?;
        let next = self.tree.push_str(text);
        self.append(next)
    }

    fn write_fmt(&mut self, args: fmt::Arguments<'_>) -> fmt::Result {
        if self.bytes_left.is_some() {
            return fmt::write(self, args);
        }
        let next = self.tree.format(args);
        self.append(next)
    }
}

pub(super) fn format_part<'a>(
    x: Operands<'_, 'a>,
    tree: &mut Scratch<'_>,
) -> VmResult<Payload<'a>> {
    let [a, _, spec] = x.op.operands;
    if !matches!(x.op.regs(), 2 | 3) || (x.op.regs() == 2 && a != 0) {
        return Err(VmFault::InvalidDag);
    }
    x.lifted(TY_STRING_ID, x.joined())?;
    let value = x.arg(1)?;
    let allowed = matches!(
        value.ty.inner,
        TY_STRING_ID | TY_INT_ID | TY_U64_ID | TY_NUMBER_ID | TY_RATIO_ID | TY_BOOL_ID
    );
    if value.ty.any_nullable() || !allowed {
        return Err(VmFault::Type);
    }
    let precision = if spec == 0 {
        None
    } else {
        let precision = spec & 0xff;
        if spec != (FMT_PRECISION_FLAG | precision)
            || precision > FMT_MAX_PRECISION
            || !matches!(value.ty.inner, TY_NUMBER_ID | TY_RATIO_ID)
        {
            return Err(VmFault::Type);
        }
        Some(usize::from(precision))
    };
    let mut writer = TextScratch::new(tree, x.read.scope, &mut [], None);
    if let Some((_, prefix)) = x.optional(0) {
        writer
            .push_text(string(prefix)?)
            .map_err(|_| VmFault::Scratch)?;
    }
    let result = match (value.get()?, precision) {
        (Payload::Text(text), None) => writer.push_text(text),
        (Payload::Bool(val), None) => write!(writer, "{val}"),
        (Payload::Int(val), None) => write!(writer, "{val}"),
        (Payload::Uint(val), None) => write!(writer, "{val}"),
        (Payload::Float(val), None) => write!(writer, "{val}"),
        (Payload::Float(val), Some(precision)) => write!(writer, "{val:.precision$}"),
        _ => return Err(VmFault::Type),
    };
    result.map_err(|_| VmFault::Scratch)?;
    Ok(Payload::Text(Text::Ref(writer.finish_text()?)))
}

pub(super) fn key_chord<'a>(x: Operands<'_, 'a>, tree: &mut Scratch<'_>) -> VmResult<Payload<'a>> {
    const MAX_HINT_BYTES: usize = 256;
    const MAX_SPOKEN_NAMES: usize = 64;

    x.exact(TY_STRING_ID | NULLABLE_TYPE_BIT)?;
    if x.joined() != TAINT_PUBLIC {
        return Err(VmFault::Type);
    }
    let mode = x.op.operands[2];
    let spoken = x.op.regs() == 7;
    if !spoken && (x.op.regs() != 3 || !matches!(mode, KEY_CHORD_CAPTION | KEY_CHORD_ARIA)) {
        return Err(VmFault::InvalidDag);
    }
    let rom = x.read.scope.bundle.text_bytes();
    let resolve = |slot| string(slot)?.resolve(tree, rom).ok_or(VmFault::Scratch);
    let hint = resolve(x.arg(0)?)?;
    if hint.len() > MAX_HINT_BYTES {
        return Ok(Payload::Null);
    }
    // ARIA describes a single simultaneous shortcut. A sequence has no
    // representation here, so skip parsing and allocating its strokes.
    if !spoken && mode == KEY_CHORD_ARIA && hint.split_whitespace().nth(1).is_some() {
        return Ok(Payload::Null);
    }
    let Some(chord) = KeyChord::from_hint(hint) else {
        return Ok(Payload::Null);
    };
    let platform = if x.arg(1)?.public_bool()? {
        ShortcutPlatform::MacOs
    } else {
        ShortcutPlatform::Control
    };
    let value = if spoken {
        let locale = x.arg(2)?;
        let separator = resolve(x.read.field(locale, 0)?)?;
        let names = x.read.field(locale, 1)?;
        let len = x.read.collection_len(names)?;
        if len > MAX_SPOKEN_NAMES {
            return Ok(Payload::Null);
        }
        let mut translations = SmallVec::<[(&str, &str); 32]>::new();
        for ordinal in 0..len {
            let pair = x.read.field(names, ordinal)?;
            translations.push((
                resolve(x.read.field(pair, 0)?)?,
                resolve(x.read.field(pair, 1)?)?,
            ));
        }
        chord.spoken_label(platform, separator, |name| {
            translations
                .iter()
                .find_map(|&(key, label)| (name == key).then_some(label))
        })
    } else if mode == KEY_CHORD_ARIA {
        chord.aria_keyshortcuts(platform)
    } else {
        Some(chord.keycap_label(platform))
    };
    match value {
        Some(value) => Ok(Payload::Text(Text::Ref(
            tree.push_str(&value).ok_or(VmFault::Scratch)?,
        ))),
        None => Ok(Payload::Null),
    }
}

fn string<'a>(slot: ValSlot<'a>) -> VmResult<Text<'a>> {
    if slot.ty.any_nullable() || slot.ty.inner != TY_STRING_ID {
        return Err(VmFault::Type);
    }
    match slot.get()? {
        Payload::Text(text) => Ok(text),
        _ => Err(VmFault::Type),
    }
}

pub(super) fn concat<'a>(
    scope: Scope<'_>,
    tree: &mut Scratch<'_>,
    a: ValSlot<'a>,
    b: ValSlot<'a>,
) -> VmResult<Payload<'a>> {
    let (a, b) = (string(a)?, string(b)?);
    let mut writer = TextScratch::new(tree, scope, &mut [], None);
    writer
        .push_text(a)
        .and_then(|()| writer.push_text(b))
        .map_err(|_| VmFault::Scratch)?;
    Ok(Payload::Text(Text::Ref(writer.finish_text()?)))
}

pub(super) fn localize<'a>(
    x: Operands<'_, 'a>,
    source: Source,
    tree: &mut Scratch<'_>,
    available: &mut [Piece],
    used: &mut usize,
) -> VmResult<Payload<'a>> {
    let [key, b, c] = x.op.operands;
    let prompt = key == u16::MAX;
    if x.op.regs() & 1 != 0
        || (x.optional(1).is_none() && b != 0)
        || (x.optional(2).is_none() && c != 0)
    {
        return Err(VmFault::InvalidDag);
    }
    if x.joined() != TAINT_PUBLIC || !matches!(x.out.id, TY_STRING_ID | TY_RICH_TEXT_ID) {
        return Err(VmFault::Type);
    }
    if prompt {
        let request = x.arg(1)?;
        if x.out.id != TY_RICH_TEXT_ID
            || x.optional(2).is_some()
            || !x.read.scope.is_kind(request.ty.id, NominalTypeKind::Tuple)
            || !matches!(x.read.collection_len(request)?, 1 | 2)
        {
            return Err(VmFault::Type);
        }
    } else if (x.out.id == TY_RICH_TEXT_ID) != x.optional(2).is_some() {
        return Err(VmFault::Type);
    }
    let prepare = |arg: Option<(Register, ValSlot<'a>)>, inline| {
        let Some((_, slot)) = arg else {
            return Ok(None);
        };
        if slot.ty.any_nullable() || !x.read.scope.is_record(slot.ty.id) {
            return Err(VmFault::Type);
        }
        let len = x.read.collection_len(slot)?;
        for i in 0..len {
            let value = x.read.field(slot, i)?;
            let ty = value.ty.id;
            value.get()?;
            if value.ty.taint != TAINT_PUBLIC
                || if inline {
                    !matches!(ty, TY_RICH_SPAN_ID | TY_RICH_TEXT_ID)
                } else {
                    !prompt
                        && !matches!(
                            ty,
                            TY_STRING_ID
                                | TY_INT_ID
                                | TY_U64_ID
                                | TY_NUMBER_ID
                                | TY_RATIO_ID
                                | TY_BOOL_ID
                        )
                }
            {
                return Err(VmFault::Type);
            }
        }
        Ok(Some(ValueRef::new(x.read, slot)))
    };
    let args = prepare(x.optional(1), false)?;
    let inline = prepare(x.optional(2), true)?;
    let request = LocaleRequest {
        source,
        key,
        args,
        inline,
    };
    let mut writer = TextScratch::new(
        tree,
        x.read.scope,
        available,
        x.optional(2).map(|(reg, _)| reg),
    );
    let output = x.read.scope.inputs.localize(request, &mut writer);
    if writer.failed {
        return Err(VmFault::Scratch);
    }
    let output = output.ok_or(VmFault::Localization)?;
    match (request.source.ty, output) {
        (TY_STRING_ID, Localized::Text) => Ok(Payload::Text(Text::Ref(writer.finish_text()?))),
        (TY_RICH_TEXT_ID, Localized::Prompt(size)) => Ok(Payload::Rich(Rich::Prompt {
            alt: Text::Ref(writer.finish_text()?),
            size,
        })),
        (TY_RICH_TEXT_ID, Localized::Rich) => {
            writer.flush_text().map_err(|_| VmFault::Scratch)?;
            let start = u16::try_from(*used).map_err(|_| VmFault::Scratch)?;
            let end = used.checked_add(writer.used).ok_or(VmFault::Scratch)?;
            let mut total = 0usize;
            for piece in writer
                .pieces
                .get_mut(..writer.used)
                .ok_or(VmFault::Scratch)?
            {
                let spans = match piece {
                    Piece::Text(_) => 1,
                    Piece::Inline {
                        record,
                        ordinal,
                        len,
                        ..
                    } => {
                        let inline = x.read.field(x.read.reg(*record)?, usize::from(*ordinal))?;
                        *len = match inline.get()? {
                            Payload::Span(_) => 1,
                            Payload::Rich(_) => x.read.rich_len(inline)?,
                            _ => return Err(VmFault::Type),
                        };
                        *len
                    }
                };
                total = total.checked_add(spans).ok_or(VmFault::Bounds)?;
            }
            *used = end;
            Ok(Payload::Rich(Rich::Localized {
                start,
                end: u16::try_from(end).map_err(|_| VmFault::Scratch)?,
                len: total,
            }))
        }
        _ => Err(VmFault::Type),
    }
}

#[derive(Clone, Copy)]
pub(super) enum SpanStyle<'a> {
    None,
    Register(Register),
    Stored(&'a UiValue),
}

#[derive(Clone, Copy)]
pub(super) struct Span<'a> {
    pub(super) text: Text<'a>,
    pub(super) style: [SpanStyle<'a>; 2],
    pub(super) inline_size: Option<[f32; 2]>,
}

impl<'a> Span<'a> {
    pub(super) fn plain(text: Text<'a>) -> Self {
        Self {
            text,
            style: [SpanStyle::None; 2],
            inline_size: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Rich<'a> {
    List(Register),
    Prompt {
        alt: Text<'a>,
        size: [f32; 2],
    },
    Chained {
        previous: Option<Register>,
        next: [Option<Register>; 2],
        len: usize,
    },
    Localized {
        start: u16,
        end: u16,
        len: usize,
    },
    Stored(&'a [UiValue]),
}

enum SpanTask<'a> {
    Fault(VmFault),
    RichChained {
        previous: Option<Register>,
        next: [Option<Register>; 2],
    },
    RichLocalized {
        start: u16,
        end: u16,
    },
    RichList(Register),
    RichStored(&'a [UiValue]),
    RichPrompt(u16),
    RichReg(Register),
    RichField {
        record: Register,
        ordinal: u16,
    },
    Registers([Option<Register>; 2]),
    List {
        reg: Register,
        index: u32,
        len: u32,
    },
    Stored(&'a [UiValue]),
    Pieces {
        index: u16,
        end: u16,
    },
}

fn inline_slot_id(parent: Option<u64>, ordinal: u16, occurrence: u16) -> u64 {
    match parent {
        None => (u64::from(occurrence) << 32) | u64::from(ordinal),
        Some(parent) => {
            let mut bytes = [0u8; 12];
            bytes[..8].copy_from_slice(&parent.to_le_bytes());
            bytes[8..10].copy_from_slice(&ordinal.to_le_bytes());
            bytes[10..12].copy_from_slice(&occurrence.to_le_bytes());
            fret_loader::blake3_64(&bytes) | (1u64 << 63)
        }
    }
}

pub(super) struct Spans<'r, 'a> {
    read: Read<'r, 'a>,
    stack: SpanStack<'a>,
    public: bool,
}

/// Nested rich values can use successive segments of the same bounded stack.
#[derive(Default)]
pub(super) struct SpanStack<'a> {
    pending: SmallVec<[SpanTask<'a>; MAX_DAG_LEN]>,
    inline_ids: SmallVec<[(u16, u64); 4]>,
    prompts: SmallVec<[(u16, Text<'a>, [f32; 2]); 2]>,
    #[cfg(test)]
    visits: usize,
}

impl<'a> SpanStack<'a> {
    pub(super) fn begin(&mut self, slot: ValSlot<'a>) -> VmResult<usize> {
        let base = self.pending.len();
        self.push_rich_slot(slot)?;
        Ok(base)
    }

    pub(super) fn finish(&mut self, base: usize) {
        self.pending.truncate(base);
        while self
            .inline_ids
            .last()
            .is_some_and(|&(depth, _)| usize::from(depth) >= base)
        {
            self.inline_ids.pop();
        }
        while self
            .prompts
            .last()
            .is_some_and(|&(depth, _, _)| usize::from(depth) >= base)
        {
            self.prompts.pop();
        }
    }

    fn push(&mut self, task: SpanTask<'a>) -> VmResult<()> {
        if self.pending.len() >= MAX_DAG_LEN {
            return Err(VmFault::Bounds);
        }
        self.pending.push(task);
        Ok(())
    }

    fn push_rich_slot(&mut self, slot: ValSlot<'a>) -> VmResult<()> {
        let task = match slot.get() {
            Ok(Payload::Rich(Rich::Chained { previous, next, .. })) => {
                SpanTask::RichChained { previous, next }
            }
            Ok(Payload::Rich(Rich::Localized { start, end, .. })) => {
                SpanTask::RichLocalized { start, end }
            }
            Ok(Payload::Rich(Rich::List(reg))) => SpanTask::RichList(reg),
            Ok(Payload::Rich(Rich::Stored(spans))) => SpanTask::RichStored(spans),
            Ok(Payload::Rich(Rich::Prompt { alt, size })) => {
                if self.pending.len() >= MAX_DAG_LEN {
                    return Err(VmFault::Bounds);
                }
                let depth = u16::try_from(self.pending.len()).map_err(|_| VmFault::Bounds)?;
                let prompt_index =
                    u16::try_from(self.prompts.len()).map_err(|_| VmFault::Bounds)?;
                self.prompts.push((depth, alt, size));
                SpanTask::RichPrompt(prompt_index)
            }
            Ok(_) => SpanTask::Fault(VmFault::Type),
            Err(fault) => SpanTask::Fault(fault),
        };
        self.push(task)
    }

    fn expand_rich(
        &mut self,
        read: Read<'_, 'a>,
        slot: ValSlot<'a>,
        inline_id: Option<u64>,
    ) -> VmResult<Option<Span<'a>>> {
        match slot.get()? {
            Payload::Rich(Rich::Chained { previous, next, .. }) => {
                self.push(SpanTask::Registers(next))?;
                if let Some(previous) = previous {
                    let _ = read.reg(previous)?;
                    self.push(SpanTask::RichReg(previous))?;
                }
                Ok(None)
            }
            Payload::Rich(Rich::Localized { start, end, .. }) => {
                self.push(SpanTask::Pieces { index: start, end })?;
                Ok(None)
            }
            Payload::Rich(Rich::List(reg)) => {
                let len = u32::try_from(read.collection_len(read.reg(reg)?)?)
                    .map_err(|_| VmFault::Bounds)?;
                self.push(SpanTask::List { reg, index: 0, len })?;
                Ok(None)
            }
            Payload::Rich(Rich::Stored(spans)) => {
                self.push(SpanTask::Stored(spans))?;
                Ok(None)
            }
            Payload::Rich(Rich::Prompt { alt, size }) => {
                let text = match inline_id {
                    Some(id) => alt.with_inline_slot(id),
                    None => alt,
                };
                Ok(Some(Span {
                    inline_size: Some(size),
                    ..Span::plain(text)
                }))
            }
            _ => Err(VmFault::Type),
        }
    }

    pub(super) fn next_span(
        &mut self,
        read: Read<'_, 'a>,
        base: usize,
        public: bool,
    ) -> VmResult<Option<Span<'a>>> {
        while self.pending.len() > base {
            while self
                .inline_ids
                .last()
                .is_some_and(|&(depth, _)| self.pending.len() <= usize::from(depth))
            {
                self.inline_ids.pop();
            }
            let inline_id = self.inline_ids.last().map(|&(_, id)| id);
            let task = self.pending.pop().ok_or(VmFault::Bounds)?;
            #[cfg(test)]
            {
                self.visits += 1;
            }
            let elem = match task {
                SpanTask::Fault(fault) => return Err(fault),
                SpanTask::RichChained { previous, next } => {
                    self.push(SpanTask::Registers(next))?;
                    if let Some(previous) = previous {
                        let _ = read.reg(previous)?;
                        self.push(SpanTask::RichReg(previous))?;
                    }
                    continue;
                }
                SpanTask::RichLocalized { start, end } => {
                    self.push(SpanTask::Pieces { index: start, end })?;
                    continue;
                }
                SpanTask::RichList(reg) => {
                    let len = u32::try_from(read.collection_len(read.reg(reg)?)?)
                        .map_err(|_| VmFault::Bounds)?;
                    self.push(SpanTask::List { reg, index: 0, len })?;
                    continue;
                }
                SpanTask::RichStored(spans) => {
                    self.push(SpanTask::Stored(spans))?;
                    continue;
                }
                SpanTask::RichPrompt(prompt_index) => {
                    let (_, alt, size) = *self
                        .prompts
                        .get(usize::from(prompt_index))
                        .ok_or(VmFault::Bounds)?;
                    if self.prompts.len() == usize::from(prompt_index) + 1 {
                        self.prompts.pop();
                    }
                    let text = match inline_id {
                        Some(id) => alt.with_inline_slot(id),
                        None => alt,
                    };
                    return Ok(Some(Span {
                        inline_size: Some(size),
                        ..Span::plain(text)
                    }));
                }
                SpanTask::RichReg(reg) => {
                    if let Some(span) = self.expand_rich(read, read.reg(reg)?, inline_id)? {
                        return Ok(Some(span));
                    }
                    continue;
                }
                SpanTask::RichField { record, ordinal } => {
                    let slot = read.field(read.reg(record)?, usize::from(ordinal))?;
                    if let Some(span) = self.expand_rich(read, slot, inline_id)? {
                        return Ok(Some(span));
                    }
                    continue;
                }
                SpanTask::Registers([Some(first), second]) => {
                    if second.is_some() {
                        self.push(SpanTask::Registers([second, None]))?;
                    }
                    read.reg(first)?
                }
                SpanTask::List { reg, index, len } if index < len => {
                    self.push(SpanTask::List {
                        reg,
                        index: index + 1,
                        len,
                    })?;
                    read.field(read.reg(reg)?, index as usize)?
                }
                SpanTask::Stored(values) => {
                    let Some((value, rest)) = values.split_first() else {
                        continue;
                    };
                    self.push(SpanTask::Stored(rest))?;
                    let mut span = super::stored::decode_span(value)?;
                    if span.inline_size.is_some()
                        && span.text.inline_slot().is_none()
                        && let Some(id) = inline_id
                    {
                        span.text = span.text.with_inline_slot(id);
                    }
                    return Ok(Some(span));
                }
                SpanTask::Pieces { index, end } if index < end => {
                    self.push(SpanTask::Pieces {
                        index: index + 1,
                        end,
                    })?;
                    match *read.pieces.get(usize::from(index)).ok_or(VmFault::Bounds)? {
                        Piece::Text(text) => return Ok(Some(Span::plain(Text::Ref(text)))),
                        Piece::Inline { len: 0, .. } => continue,
                        Piece::Inline {
                            record,
                            ordinal,
                            occurrence,
                            ..
                        } => {
                            let slot_id = inline_slot_id(inline_id, ordinal, occurrence);
                            let slot = read.field(read.reg(record)?, usize::from(ordinal))?;
                            if slot.ty.taint != TAINT_PUBLIC || is_nullable(slot.ty.id) {
                                return Err(VmFault::Type);
                            }
                            if slot.ty.id == TY_RICH_TEXT_ID {
                                let depth = u16::try_from(self.pending.len())
                                    .map_err(|_| VmFault::Bounds)?;
                                self.push(SpanTask::RichField { record, ordinal })?;
                                self.inline_ids.push((depth, slot_id));
                                continue;
                            }
                            if public && slot.ty.taint != TAINT_PUBLIC {
                                return Err(VmFault::Type);
                            }
                            let mut span = checked_span(slot)?;
                            if span.inline_size.is_some() && span.text.inline_slot().is_none() {
                                span.text = span.text.with_inline_slot(slot_id);
                            }
                            return Ok(Some(span));
                        }
                    }
                }
                _ => continue,
            };
            if public && elem.ty.taint != TAINT_PUBLIC {
                return Err(VmFault::Type);
            }
            let mut span = checked_span(elem)?;
            if span.inline_size.is_some()
                && span.text.inline_slot().is_none()
                && let Some(id) = inline_id
            {
                span.text = span.text.with_inline_slot(id);
            }
            return Ok(Some(span));
        }
        Ok(None)
    }
}

impl<'a> Iterator for Spans<'_, 'a> {
    type Item = VmResult<Span<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.stack.next_span(self.read, 0, self.public) {
            Ok(span) => span.map(Ok),
            Err(error) => {
                self.stack.finish(0);
                Some(Err(error))
            }
        }
    }
}

pub(super) fn rich_span<'a>(x: Operands<'_, 'a>) -> VmResult<Payload<'a>> {
    let [_, b, c] = x.op.operands;
    if x.op.regs() & 1 == 0
        || (x.optional(1).is_none() && b != 0)
        || (x.optional(2).is_none() && c != 0)
    {
        return Err(VmFault::InvalidDag);
    }
    let a = x.arg(0)?;
    if a.ty.any_nullable() || !matches!(a.ty.inner, TY_STRING_ID | TY_RICH_SPAN_ID) {
        return Err(VmFault::Type);
    }
    x.lifted(TY_RICH_SPAN_ID, a.ty.taint)?;
    let mut span = match a.get()? {
        Payload::Text(text) => Span::plain(text),
        Payload::Span(span) => span,
        _ => return Err(VmFault::Type),
    };
    for position in 1..=2 {
        if let Some((reg, value)) = x.optional(position) {
            if value.ty.taint != TAINT_PUBLIC {
                return Err(VmFault::Type);
            }
            let fields = span_style_fields(x.read, value)?;
            if fields == 0 {
                continue;
            }
            let mut next = [SpanStyle::None; 2];
            let mut used = 0;
            for previous in span.style {
                if let Some(previous_value) = x.read.span_style(previous)?
                    && span_style_fields(x.read, previous_value)? & !fields != 0
                {
                    next[used] = previous;
                    used += 1;
                }
            }
            *next.get_mut(used).ok_or(VmFault::Bounds)? = SpanStyle::Register(reg);
            span.style = next;
        }
    }
    Ok(Payload::Span(span))
}

fn span_style_fields<'a>(read: Read<'_, 'a>, slot: ValSlot<'a>) -> VmResult<u16> {
    use fret_loader::schema::rich_span_fields::CANONICAL_LEN;
    // Only canonical style records contribute paint fields. The base span remains usable
    // when an ABI v1 bundle supplies an operand without a canonical style record.
    if !matches!(slot.get()?, Payload::Collection(_)) || read.collection_len(slot)? != CANONICAL_LEN
    {
        return Ok(0);
    }
    let mut present = 0;
    for field in 0..CANONICAL_LEN {
        if !matches!(read.field(slot, field)?.get()?, Payload::Null) {
            present |= 1 << field;
        }
    }
    Ok(present)
}

pub(super) fn rich_text<'a>(x: Operands<'_, 'a>) -> VmResult<Payload<'a>> {
    let [a, _, c] = x.op.operands;
    x.lifted(TY_RICH_TEXT_ID, x.joined())?;
    if x.op.regs() == 1 {
        x.shape(1, 6)?;
        let (reg, list) = x.register(0)?;
        if list.ty.any_nullable() || !x.read.scope.is_kind(list.ty.inner, NominalTypeKind::List) {
            return Err(VmFault::Type);
        }
        let elem = x.read.scope.child(list.ty.inner, 0)?;
        if elem.any_nullable() || elem.inner != TY_RICH_SPAN_ID {
            return Err(VmFault::Type);
        }
        x.read.collection_len(list)?;
        return Ok(Payload::Rich(Rich::List(reg)));
    }
    if x.op.regs() & 2 == 0
        || (x.optional(0).is_none() && a != 0)
        || (x.optional(2).is_none() && c != 0)
    {
        return Err(VmFault::InvalidDag);
    }
    let previous = x
        .optional(0)
        .map(|(reg, value)| {
            if value.ty.any_nullable() || value.ty.inner != TY_RICH_TEXT_ID {
                return Err(VmFault::Type);
            }
            Ok((reg, x.read.rich_len(value)?))
        })
        .transpose()?;
    let mut len = previous.map_or(0, |(_, len)| len);
    let mut next = [None; 2];
    for (index, slot) in next.iter_mut().enumerate() {
        if let Some((reg, value)) = x.optional(index + 1) {
            checked_span(value)?;
            *slot = Some(reg);
            len = len.checked_add(1).ok_or(VmFault::Bounds)?;
        }
    }
    Ok(Payload::Rich(Rich::Chained {
        previous: previous.map(|(reg, _)| reg),
        next,
        len,
    }))
}

fn checked_span<'a>(slot: ValSlot<'a>) -> VmResult<Span<'a>> {
    if slot.ty.any_nullable() || slot.ty.inner != TY_RICH_SPAN_ID {
        return Err(VmFault::Type);
    }
    match slot.get()? {
        Payload::Span(span) => Ok(span),
        _ => Err(VmFault::Type),
    }
}

impl<'r, 'a> Read<'r, 'a> {
    pub(super) fn span_style(self, style: SpanStyle<'a>) -> VmResult<Option<ValSlot<'a>>> {
        match style {
            SpanStyle::None => Ok(None),
            SpanStyle::Register(reg) => Ok(Some(self.reg(reg)?)),
            SpanStyle::Stored(value) => super::stored::decode_style(self.scope, value),
        }
    }

    pub(super) fn rich_len(self, slot: ValSlot<'a>) -> VmResult<usize> {
        match slot.get()? {
            Payload::Rich(Rich::Chained { len, .. } | Rich::Localized { len, .. }) => Ok(len),
            Payload::Rich(Rich::Prompt { .. }) => Ok(1),
            Payload::Rich(Rich::List(reg)) => self.collection_len(self.reg(reg)?),
            Payload::Rich(Rich::Stored(spans)) => Ok(spans.len()),
            _ => Err(VmFault::Type),
        }
    }

    pub(super) fn spans(self, slot: ValSlot<'a>) -> Spans<'r, 'a> {
        let mut stack = SpanStack::default();
        let _ = stack.begin(slot);
        Spans {
            read: self,
            stack,
            public: slot.ty.taint == TAINT_PUBLIC,
        }
    }

    #[cfg(all(test, feature = "source"))]
    pub(super) fn span(self, slot: ValSlot<'a>, ordinal: usize) -> VmResult<Span<'a>> {
        if ordinal >= self.rich_len(slot)? {
            return Err(VmFault::Bounds);
        }
        self.spans(slot).nth(ordinal).ok_or(VmFault::Bounds)?
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    #[test]
    fn repeated_empty_localized_slots_do_not_expand() {
        use super::super::{InputValue, OP_BYTES, VmInputs};
        use core::cell::Cell;
        use fret_compiler::{CompileOptions, MemoryPackageFs};
        use fret_loader::{MountProfile, OP_LOAD_I18N, SectionKind};

        #[derive(Default)]
        struct RepeatedSlots(Cell<usize>);
        impl VmInputs for RepeatedSlots {
            fn load(&self, _: Source) -> Option<InputValue<'_>> {
                None
            }

            fn localize(
                &self,
                _: LocaleRequest<'_>,
                writer: &mut TextScratch<'_, '_>,
            ) -> Option<Localized> {
                for _ in 0..8 {
                    writer.push_inline(0).ok()?;
                }
                let calls = self.0.get() + 1;
                self.0.set(calls);
                if calls == 9 {
                    writer.push_text(Text::Borrowed("ok")).ok()?;
                }
                Some(Localized::Rich)
            }
        }

        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[i18n]\ncanonical = 'en.ftl'\n");
        let slots = r#"<strong data-l10n-name="mark"/>"#.repeat(8);
        fs.insert_text("en.ftl", format!("repeat = {slots}\nend = {slots}ok\n"));
        let mut empty = String::from("rich([])");
        for _ in 0..8 {
            empty = format!(r#"t("repeat", inline: {{ mark: {empty} }})"#);
        }
        fs.insert_text(
            "src/main.fret",
            format!(
                r#"@fret(1)
export component App() {{
    rich_text(t("end", inline: {{ mark: {empty} }}))
}}
"#
            ),
        );
        let compiled = fret_compiler::compile_package(&fs, "", None, &CompileOptions::default());
        let bytes = compiled
            .fretb
            .unwrap_or_else(|| panic!("{:?}", compiled.diagnostics));
        let bundle =
            super::super::FretBundle::from_fretb(&bytes, &MountProfile::default()).unwrap();
        let dag = (0..bundle
            .section_entry(SectionKind::FlatExprDag)
            .unwrap()
            .elem_count)
            .find(|&id| {
                bundle.dag(id).is_some_and(|dag| {
                    dag.result_ty == TY_RICH_TEXT_ID
                        && dag
                            .ops
                            .as_chunks::<OP_BYTES>()
                            .0
                            .iter()
                            .filter(|op| op[0] == OP_LOAD_I18N)
                            .count()
                            == 9
                })
            })
            .unwrap();
        let mut tree = UiTree::new();
        tree.begin_frame();
        let inputs = RepeatedSlots::default();
        let result = super::super::evaluate(&bundle, dag, &inputs, &mut tree).unwrap();
        assert_eq!(inputs.0.get(), 9);
        let mut spans = Read {
            scope: result.scope,
            slots: &result.slots,
            pieces: &result.pieces,
        }
        .spans(result.root);
        let span = spans.next().unwrap().unwrap();
        assert_eq!(span.text.resolve(&tree, bundle.text_bytes()), Some("ok"));
        assert!(spans.next().is_none());
        assert_eq!(spans.stack.visits, 11);

        let stored = result.value().to_owned_value(&tree, false).unwrap();
        let [span] = stored.as_list().unwrap() else {
            panic!("expected a single stored span");
        };
        assert_eq!(span.as_list().unwrap()[0].as_str(), Some("ok"));
    }

    #[test]
    fn chained_spans_are_visited_in_order_without_allocation() {
        use super::super::{InputValue, VmInputs, value::Type};

        struct NoInputs;
        impl VmInputs for NoInputs {
            fn load(&self, _: Source) -> Option<InputValue<'_>> {
                None
            }
        }

        let bundle = super::super::FretBundle::compile_single_module(
            "@fret(1)\nexport component Main() { frame }",
        )
        .unwrap();
        let ty = |id| Type {
            id,
            inner: id,
            taint: TAINT_PUBLIC,
        };
        for count in [32, 240] {
            let mut slots = vec![ValSlot::new(
                ty(TY_RICH_SPAN_ID),
                Payload::Span(Span::plain(Text::Borrowed("span"))),
            )];
            for index in 0..count {
                slots.push(ValSlot::new(
                    ty(TY_RICH_TEXT_ID),
                    Payload::Rich(Rich::Chained {
                        previous: (index != 0).then_some(index as Register),
                        next: [Some(0), None],
                        len: index + 1,
                    }),
                ));
            }
            let read = Read {
                scope: Scope {
                    bundle: &bundle,
                    inputs: &NoInputs,
                    is_mod: false,
                    mod_hdr: false,
                },
                slots: &slots,
                pieces: &[],
            };
            let allocations = allocation_counter::measure(|| {
                let mut spans = read.spans(slots[count]);
                for _ in 0..count {
                    assert!(matches!(
                        spans.next(),
                        Some(Ok(Span {
                            text: Text::Borrowed("span"),
                            ..
                        }))
                    ));
                }
                assert!(spans.next().is_none());
                assert_eq!(spans.stack.visits, count * 2);
            });
            assert_eq!(allocations.count_total, 0);
        }
        assert!(
            core::mem::size_of::<SpanTask<'_>>() <= 24,
            "SpanTask grew to {} bytes and threatens the 1 MiB unoptimized stack budget",
            core::mem::size_of::<SpanTask<'_>>()
        );
    }
}
