//! Per-module columns with item-relative addressing. A view holds one pointer and an index.
use super::*;
use fret_syntax::TextRange;
use std::sync::Arc;

/// Diagnostic anchors in addition to the typed record spans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Anchor {
    /// Documentation comments, kept out of body fingerprints.
    DocComment,
    /// Whole props expansion.
    Spread,
    /// Property, parameter or contract key.
    Key,
    /// Operator token.
    Operator,
    /// Parenthesized actuals including delimiters.
    Actuals,
    /// Node braces including delimiters.
    NodeBody,
    /// Arrow through the delegated slot and fallback.
    SlotDelegation,
    /// Visibility, ownership or declaration modifier.
    Modifier,
    /// One entry per structural instruction in the statement column.
    Statement,
    /// One entry per argument in the argument column.
    Argument,
    /// Authored local and declaration binder names in lexical order.
    Binder,
    /// Local side of each top-level binder, aligned with ItemTree::binders.
    DeclBinder,
}
const ANCHORS: usize = Anchor::DeclBinder as usize + 1;
const _: () = assert!(COLUMNS + ANCHORS <= u32::BITS as usize);
/// Parallel offset index for one record family.
pub trait Mapped {
    #[doc(hidden)]
    const COLUMN: usize;
}
/// Positions in the current source revision, separate from shareable bodies.
#[derive(Debug, Default, PartialEq, Eq, Hash)]
pub struct SourceMap {
    items: Box<[TextRange]>,
    offsets: Box<[u32]>,
    // One u32 start per item and one end per populated family.
    families: Box<[(u32, u32)]>,
    ranges: Box<[u8]>,
    checkpoints: Box<[u32]>,
}
impl SourceMap {
    /// Number of mapped items.
    pub fn len(&self) -> usize {
        self.items.len()
    }
    /// True for a module without declarations.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    /// Full declaration range.
    pub fn item(&self, id: ItemId) -> Option<TextRange> {
        self.items.get(id.index()).copied()
    }
    fn column(&self, id: ItemId, col: usize) -> Option<std::ops::Range<usize>> {
        let &(base, mask) = self.families.get(id.index())?;
        let bit = 1u32.checked_shl(col as u32)?;
        let i = (base + (mask & (bit - 1)).count_ones()) as usize;
        Some(
            *self.offsets.get(i)? as usize
                ..*self.offsets.get(i + usize::from(mask & bit != 0))? as usize,
        )
    }
    fn decode(&self, item: ItemId, index: usize) -> Option<TextRange> {
        let mut data = self
            .ranges
            .get(*self.checkpoints.get(index / STRIDE)? as usize..)?;
        let mut end = 0;
        let mut start = 0;
        for _ in 0..=index % STRIDE {
            let mut code = u32::from(take(&mut data)?);
            let (gap, len) = if code == 255 {
                code = read_number(&mut data)?;
                (
                    ((code >> 1) as i32) ^ -((code & 1) as i32),
                    read_number(&mut data)?,
                )
            } else {
                ((code / 16) as i32 - 3, code % 16)
            };
            start = u32::checked_add_signed(end, gap)?;
            end = start.checked_add(len)?;
        }
        let base = self.item(item)?.start;
        Some(TextRange::new(
            base.checked_add(start)?,
            base.checked_add(end)?,
        ))
    }
    /// Locate an exact diagnostic range in a shareable body, independent of trivia.
    pub(crate) fn diagnostic_index(
        &self,
        item: ItemId,
        span: (u32, u32),
    ) -> Option<(usize, usize)> {
        for column in 0..COLUMNS + ANCHORS {
            for (index, offset) in self.column(item, column)?.enumerate() {
                let range = self.decode(item, offset)?;
                if (range.start, range.end) == span {
                    return Some((column, index));
                }
            }
        }
        None
    }

    pub(crate) fn diagnostic_span(
        &self,
        item: ItemId,
        (column, index): (usize, usize),
    ) -> Option<(u32, u32)> {
        let range = self.decode(item, self.column(item, column)?.nth(index)?)?;
        Some((range.start, range.end))
    }

    /// Resolve an argument by its item-local index including named and repeated arguments.
    pub fn argument(&self, item: ItemId, index: usize) -> Option<TextRange> {
        let col = self.column(item, COLUMNS + Anchor::Argument as usize)?;
        if index >= col.len() {
            return None;
        }
        self.decode(item, col.start + index)
    }
    /// Name of a declaration binder, using the local alias for a selected import.
    pub fn binder(&self, item: ItemId, index: usize) -> Option<TextRange> {
        let col = self.column(item, COLUMNS + Anchor::DeclBinder as usize)?;
        if index >= col.len() {
            return None;
        }
        self.decode(item, col.start + index)
    }
    /// Join structural statement indices with their precise occurrence ranges.
    pub fn statements<'a>(
        &'a self,
        item: ItemId,
        body: &'a BodyHir,
    ) -> impl Iterator<Item = (usize, TextRange)> + 'a {
        body.stmts()
            .iter()
            .enumerate()
            .filter_map(|(i, s)| structural(*s).then_some(i))
            .zip(self.anchors(item, Anchor::Statement))
    }
    /// Span of one body-local record.
    pub fn range<T: Mapped>(&self, item: ItemId, id: Handle<T>) -> Option<TextRange> {
        let col = self.column(item, T::COLUMN)?;
        (id.index() < col.len()).then(|| self.decode(item, col.start + id.index()))?
    }
    /// Full declaration range for a stable declaration identity.
    pub fn item_for(&self, items: &ItemTree, local: LocalDefId) -> Option<TextRange> {
        self.item(items.item_id(local)?)
    }
    /// Span of an owner-qualified record in this snapshot, rejecting wrong-file,
    /// shifted-out, or stale body handles.
    pub fn range_for<T: Mapped + BodyRecord>(
        &self,
        file: crate::query::FileId,
        items: &ItemTree,
        hir: &HirModule,
        key: OwnerQualified<T>,
    ) -> Option<TextRange> {
        if key.owner.file != file {
            return None;
        }
        let id = items.item_id(key.owner.local)?;
        let body = hir.body(id)?;
        key.resolve_in_body(body)?;
        self.range(id, key.id)
    }
    /// Exact diagnostic anchors in occurrence order.
    pub fn anchors(&self, item: ItemId, kind: Anchor) -> impl Iterator<Item = TextRange> + '_ {
        self.column(item, COLUMNS + kind as usize)
            .into_iter()
            .flatten()
            .filter_map(move |i| self.decode(item, i))
    }
}
// Restart every 32 records, bounding random access independently of file size.
// Most adjacent short ranges fit one gap/length byte. Other ranges use two
// variable-length integers, including nested and wide source locations.
const STRIDE: usize = 32;
fn take(input: &mut &[u8]) -> Option<u8> {
    let (&head, tail) = input.split_first()?;
    *input = tail;
    Some(head)
}
fn read_number(input: &mut &[u8]) -> Option<u32> {
    let mut result = 0;
    for shift in (0..32).step_by(7) {
        let b = take(input)?;
        result |= u32::from(b & 127) << shift;
        if b < 128 {
            return Some(result);
        }
    }
    None
}
pub(super) fn write_number(out: &mut Vec<u8>, mut n: u32) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn structural(s: HirStmt) -> bool {
    matches!(
        s,
        HirStmt::Control(..)
            | HirStmt::Declare(..)
            | HirStmt::Motion(..)
            | HirStmt::ValueArm(_)
            | HirStmt::StateScope(_)
            | HirStmt::Binder(_)
            | HirStmt::Generic(_)
    )
}
#[derive(Default)]
pub(super) struct Locations {
    pub items: Vec<TextRange>,
    pub spans: Vec<(usize, TextRange)>,
    offsets: Vec<u32>,
    ranges: Vec<u8>,
    occurrences: usize,
    previous: u32,
    checkpoints: Vec<u32>,
    families: Vec<(u32, u32)>,

    ordered: Vec<TextRange>,
}
impl Locations {
    // Copy a position-only projection when the complete item text is unchanged.
    pub(super) fn relocate(
        &mut self,
        old: &SourceMap,
        id: ItemId,
        span: TextRange,
    ) -> Result<(), ArenaError> {
        let start = old.item(id).ok_or(ArenaError)?.start;
        for col in 0..COLUMNS + ANCHORS {
            for index in old.column(id, col).ok_or(ArenaError)? {
                let r = old.decode(id, index).ok_or(ArenaError)?;
                self.spans.push((
                    col,
                    TextRange::new(span.start + (r.start - start), span.start + (r.end - start)),
                ));
            }
        }
        self.finish_item(span);
        Ok(())
    }
    pub fn statement(&mut self, s: HirStmt, span: TextRange) {
        if structural(s) {
            self.anchor(Anchor::Statement, span)
        }
    }
    pub fn anchor(&mut self, kind: Anchor, span: TextRange) {
        self.spans.push((COLUMNS + kind as usize, span))
    }
    pub fn finish_item(&mut self, span: TextRange) {
        self.items.push(span);
        let mut next = [0usize; COLUMNS + ANCHORS];
        for &(col, _) in &self.spans {
            next[col] += 1;
        }
        let mut end = 0;
        let base = self.offsets.len() as u32;
        let mut mask = 0;
        for (i, count) in next.iter_mut().enumerate() {
            if *count > 0 {
                mask |= 1 << i;
                self.offsets.push((self.occurrences + end) as u32);
            }
            let n = *count;
            *count = end;
            end += n;
        }
        self.families.push((base, mask));
        self.ordered.resize(end, span);
        for (col, s) in self.spans.drain(..) {
            self.ordered[next[col]] = s;
            next[col] += 1;
        }
        for s in &self.ordered {
            if self.occurrences.is_multiple_of(STRIDE) {
                self.checkpoints.push(self.ranges.len() as u32);
                self.previous = 0;
            }
            let start = s.start - span.start;
            let gap = start as i32 - self.previous as i32;
            let len = s.end - s.start;
            if (-3..=11).contains(&gap) && len < 16 {
                self.ranges.push(((gap + 3) as u8) * 16 + len as u8);
            } else {
                self.ranges.push(255);
                write_number(&mut self.ranges, ((gap << 1) ^ (gap >> 31)) as u32);
                write_number(&mut self.ranges, len);
            }
            self.occurrences += 1;
            self.previous = s.end - span.start;
        }
    }
    pub fn reserve(&mut self, n: usize, count: usize) {
        self.items.reserve(count);
        self.families.reserve(count);
        self.offsets.reserve(count * 8);
        self.spans.reserve((n / 12).min(1024));
        self.ordered.reserve((n / 12).min(1024));
        self.ranges.reserve(n / 2);
        self.checkpoints.reserve(n / 130);
    }
    pub fn freeze(mut self) -> SourceMap {
        self.offsets.push(self.occurrences as u32);
        SourceMap {
            items: self.items.into(),
            families: self.families.into(),
            checkpoints: self.checkpoints.into(),
            offsets: self.offsets.into(),
            ranges: self.ranges.into(),
        }
    }
}
/// Read-only typed slab local to a single item.
#[derive(Debug, Clone, Copy)]
pub struct Pool<'a, T>(&'a [T]);
impl<'a, T> Pool<'a, T> {
    /// All records in allocation order.
    pub fn values(&self) -> &'a [T] {
        self.0
    }
    /// Get a record by checked local index.
    pub fn get(&self, id: Handle<T>) -> Option<&'a T> {
        self.0.get(id.index())
    }
    /// Enumerate local indices with their records.
    pub fn iter(&self) -> impl Iterator<Item = (Handle<T>, &'a T)> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, v)| Some((Handle::new(i)?, v)))
    }
    /// Number of records.
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// True if there are no records.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
// Each column has one definition. This keeps the local index, its optional
// location column, the equality check and the frozen slice in sync. Estimates
// are bytes of input per record. Zero leaves rare columns unallocated.
macro_rules! columns {
    ($($col:ident:$ty:ident=$weight:literal),+; $($extra:ident:$et:ty=$ew:literal),+) => {
        #[derive(Debug, Clone, Copy, Default)]
        struct Start<T=u32> { $($col:T,)+ $($extra:T,)+ }

        #[derive(Debug)]
        enum Offsets {
            Narrow(Box<[Start<u16>]>),
            Wide(Box<[Start]>),
        }
        impl Offsets {
            fn freeze(starts: Vec<Start>) -> Self {
                // The final sentinel bounds every monotonically increasing index.
                if starts.last().is_some_and(|s| {
                    $(u16::try_from(s.$col).is_ok() &&)+ $(u16::try_from(s.$extra).is_ok())&&+
                }) {
                    Self::Narrow(starts.into_iter().map(|s| Start {
                        $($col: s.$col as u16,)+ $($extra: s.$extra as u16,)+
                    }).collect())
                } else {
                    Self::Wide(starts.into())
                }
            }
        }
        #[derive(Debug)]
        struct Storage {
            starts: Offsets,
            $($col: Box<[$ty]>,)+ $($extra: Box<[$et]>,)+
        }
        #[derive(Default)]
        pub(super) struct Columns {
            start: Start,
            starts: Vec<Start>,
            $(pub $col: Vec<$ty>,)+ $(pub $extra: Vec<$et>,)+
        }
        #[repr(usize)]
        enum Column { $($ty,)+ End }
        const COLUMNS: usize = Column::End as usize;
        $(impl BodyRecord for $ty {
            fn lookup(body: &BodyHir, id: Handle<Self>) -> Option<&Self> {
                body.$col().values().get(id.index())
            }
        })+
        $(impl Mapped for $ty { const COLUMN: usize = Column::$ty as usize; })+

        pub(super) trait Stored { fn base(cols: &Columns) -> usize; }
        $(impl Stored for $ty { fn base(cols: &Columns) -> usize { cols.start.$col as usize } })+
        $(impl Stored for $et { fn base(cols: &Columns) -> usize { cols.start.$extra as usize } })+
        impl Storage {
            fn bytes(&self) -> usize {
                size_of::<Self>() + match &self.starts {
                    Offsets::Narrow(s)=>std::mem::size_of_val(&**s),
                    Offsets::Wide(s)=>std::mem::size_of_val(&**s),
                } $(+ self.$col.len()*size_of::<$ty>())+ $(+self.$extra.len()*size_of::<$et>())+
            }
        }
        impl Columns {
            fn append(&mut self, b: &BodyHir) {
                $(self.$col.extend_from_slice(b.$col().values());)+
                $(self.$extra.extend_from_slice(b.$extra());)+
                self.finish_item();
            }
            // Freeze disjoint declaration and shared slabs directly from one staging
            // buffer. No shared view holds a reference to declaration storage.
            fn select(&self, roots: &[Root], shared: bool) -> Option<Arc<Storage>> {
                let selected = || roots.iter().enumerate()
                    .filter(|(_, r)| r.3.is_none() && shareable(r.0.kind) == shared)
                    .map(|(i, _)| i);
                let count = selected().count();
                if count == 0 { return None; }
                let mut starts = Vec::with_capacity(count + 1);
                let mut end = Start::default();
                for i in selected() {
                    starts.push(end);
                    $(end.$col += self.starts[i + 1].$col - self.starts[i].$col;)+
                    $(end.$extra += self.starts[i + 1].$extra - self.starts[i].$extra;)+
                }
                starts.push(end);
                Some(Arc::new(Storage {
                    starts: Offsets::freeze(starts),
                    $($col: self.copy_column(&self.$col, end.$col, selected(), |s| s.$col),)+
                    $($extra: self.copy_column(&self.$extra, end.$extra, selected(), |s| s.$extra),)+
                }))
            }
            fn copy_column<T: Copy>(
                &self, values: &[T], len: u32, indices: impl Iterator<Item = usize>,
                offset: impl Fn(&Start) -> u32,
            ) -> Box<[T]> {
                if len == 0 { return Box::default(); }
                let mut out = Vec::with_capacity(len as usize);
                for i in indices {
                    let from = offset(&self.starts[i]) as usize;
                    let to = offset(&self.starts[i + 1]) as usize;
                    out.extend_from_slice(&values[from..to]);
                }
                out.into_boxed_slice()
            }
            pub fn reserve(&mut self, n: usize, count: usize) {
                self.starts.reserve(count + 1);
                $(if let Some(capacity) = n.checked_div($weight) { self.$col.reserve_exact(capacity); })+
                $(if let Some(capacity) = n.checked_div($ew) { self.$extra.reserve_exact(capacity); })+
            }
            pub fn finish_item(&mut self) {
                self.starts.push(self.start);
                self.start = Start {
                    $($col: self.$col.len() as u32,)+ $($extra: self.$extra.len() as u32,)+
                };
            }
            fn freeze(mut self) -> Arc<Storage> {
                self.starts.push(self.start);
                Arc::new(Storage {
                    starts: Offsets::freeze(self.starts),
                    $($col: self.$col.into(),)+ $($extra: self.$extra.into(),)+
                })
            }
            $(pub fn $col(&mut self, map: &mut Locations, value: $ty, span: TextRange)
                -> Result<Handle<$ty>, ArenaError> {
                let id = Handle::new(self.local::<$ty>(self.$col.len())).ok_or(ArenaError)?;
                self.$col.push(value);
                map.spans.push((<$ty>::COLUMN, span));
                Ok(id)
            })+
        }
        impl BodyHir {
            fn live_bytes(&self) -> usize {
                0 $(+ std::mem::size_of_val(self.$col().values()))+
                  $(+ std::mem::size_of_val(self.$extra()))+
            }
            $(#[doc=concat!("Local ", stringify!($col), " arena.")]
            pub fn $col(&self) -> Pool<'_, $ty> {
                Pool(&self.storage.$col[local_range!(self, $col)])
            })+
            $(#[doc=concat!("Local ", stringify!($extra), " data.")]
            pub fn $extra(&self) -> &[$et] {
                &self.storage.$extra[local_range!(self, $extra)]
            })+
        }
        impl PartialEq for BodyHir {
            fn eq(&self, other: &Self) -> bool {
                self.root == other.root && self.fingerprint == other.fingerprint
                    $(&& self.$col().values() == other.$col().values())+
                    $(&& self.$extra() == other.$extra())+
            }
        }
        impl SourceMap {
            pub(super) fn aligned(&self, id: ItemId, b: &BodyHir) -> bool {
                let Some(owner) = self.item(id) else { return false };
                $(self.column(id, <$ty>::COLUMN).is_some_and(|s| s.len() == b.$col().len()) &&)+
                self.anchors(id, Anchor::Argument).count()==b.args().len() &&
                self.anchors(id, Anchor::Statement).count()==b.stmts().iter().filter(|s|structural(**s)).count() &&
                (0..COLUMNS+ANCHORS).all(|i| self.column(id, i).is_some_and(|s| {
                    s.into_iter().all(|idx| self.decode(id, idx).is_some_and(|r| {
                        r.start >= owner.start && r.start <= r.end && r.end <= owner.end
                    }))
                }))
            }
        }
    };
}
macro_rules! local_range {
    ($body:ident,$field:ident) => {{
        let i = $body.index as usize;
        match &$body.storage.starts {
            Offsets::Narrow(v) => v[i].$field as usize..v[i + 1].$field as usize,
            Offsets::Wide(v) => v[i].$field as usize..v[i + 1].$field as usize,
        }
    }};
}
columns! {
    exprs:HirExpr=24, nodes:HirNode=200, types:HirType=240, patterns:HirPattern=900,
    params:HirParam=300, attrs:HirAttr=50, parts:VisualPart=800, forwards:Forward=0,
    slots:Slot=0, attachments:Attachment=0, rules:RuleArm=0, caps:CapRef=400,
    paths:GenericPath=0, skins:HirSkin=0, branches:WhenElse=0,
    patches:ThemePatch=0, patch_entries:ThemePatchEntry=0, skin_matches:SkinMatch=0;
    dependencies:BodyDependency=0, long_blocks:Slice<HirStmt>=0, bytes:u8=3, names:Symbol=55, stmts:HirStmt=20,
    args:HirArg=80, candidates:Candidate=0, digests:FrozenSite=400, exact:ExactDigest=400
}
impl Columns {
    pub(super) fn base<T: Stored>(&self) -> usize {
        T::base(self)
    }
    pub(super) fn local<T: Stored>(&self, len: usize) -> usize {
        len - self.base::<T>()
    }
    pub(super) fn text(&self, id: Symbol) -> &str {
        spelling(&self.bytes[self.base::<u8>()..], id).unwrap_or_default()
    }
}
fn spelling(bytes: &[u8], id: Symbol) -> Option<&str> {
    let mut bytes = bytes.get(id.index()..)?;
    let len = read_number(&mut bytes)? as usize;
    std::str::from_utf8(bytes.get(..len)?).ok()
}
/// Immutable view into compact columns. Local numbering starts over for each item.
#[derive(Debug)]
pub struct BodyHir {
    storage: Arc<Storage>,
    index: u32,
    root: HirItem,
    fingerprint: u64,
    eval_fingerprint: u64,
}
impl Eq for BodyHir {}
impl BodyHir {
    /// Root declaration.
    pub fn root(&self) -> HirItem {
        self.root
    }
    /// Resolve a local symbol.
    pub fn text(&self, s: Symbol) -> Option<&str> {
        spelling(self.bytes(), s)
    }
    /// Content fingerprint used for quick rejection before structural equality.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
    /// Alpha-normalized implementation fingerprint for evaluation dependencies.
    pub(super) fn eval_fingerprint(&self) -> u64 {
        self.eval_fingerprint
    }
}

/// Declarations without executable bodies are inline views. Body-bearing declarations
/// have independent identities, even when sharing immutable column storage.
#[derive(Debug, PartialEq, Eq)]
pub enum ItemBody {
    /// A compact declaration view.
    Declaration(BodyHir),
    /// An independently reusable function, skin, or component body.
    Shared(Arc<BodyHir>),
}
impl AsRef<BodyHir> for ItemBody {
    fn as_ref(&self) -> &BodyHir {
        match self {
            Self::Declaration(b) => b,
            Self::Shared(b) => b,
        }
    }
}
/// Immutable module snapshot.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HirModule {
    bodies: Box<[ItemBody]>,
}
type Root = (HirItem, u64, u64, Option<Arc<BodyHir>>);
fn shareable(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Component
            | ItemKind::Fn
            | ItemKind::Skin
            | ItemKind::Tokens
            | ItemKind::Theme
            | ItemKind::Keyframes
            | ItemKind::Keymap
            | ItemKind::ModOverride
            | ItemKind::Computed
    )
}
impl HirModule {
    /// Resolve a file-local index.
    pub fn body(&self, id: ItemId) -> Option<&BodyHir> {
        self.bodies.get(id.index()).map(AsRef::as_ref)
    }
    /// Resolve the current body for a stable declaration identity.
    pub fn body_for(&self, items: &ItemTree, local: LocalDefId) -> Option<&BodyHir> {
        self.body(items.item_id(local)?)
    }
    /// Resolve a cross-owner handle against this module, verifying file identity,
    /// stable declaration identity, and body fingerprint.
    pub fn resolve<T: BodyRecord>(
        &self,
        file: crate::query::FileId,
        items: &ItemTree,
        key: OwnerQualified<T>,
    ) -> Option<&T> {
        if key.owner.file != file {
            return None;
        }
        let body = self.body_for(items, key.owner.local)?;
        key.resolve_in_body(body)
    }
    /// Independently retained implementation, where present.
    pub fn shared(&self, id: ItemId) -> Option<&Arc<BodyHir>> {
        match self.bodies.get(id.index())? {
            ItemBody::Shared(b) => Some(b),
            _ => None,
        }
    }
    /// All declarations in lexical order.
    pub fn bodies(&self) -> &[ItemBody] {
        &self.bodies
    }
    pub(super) fn freeze(mut cols: Columns, roots: Vec<Root>) -> Self {
        cols.starts.push(cols.start);
        let slabs = [cols.select(&roots, false), cols.select(&roots, true)];
        let mut next = [0u32; 2];
        let bodies = roots
            .into_iter()
            .map(|(root, fingerprint, eval_fingerprint, existing)| {
                if let Some(body) = existing {
                    return ItemBody::Shared(body);
                }
                let shared = shareable(root.kind);
                let class = usize::from(shared);
                let index = next[class];
                next[class] += 1;
                let storage = slabs[class]
                    .as_ref()
                    .expect("nonempty storage class")
                    .clone();
                let body = BodyHir {
                    storage,
                    index,
                    root,
                    fingerprint,
                    eval_fingerprint,
                };
                if shared {
                    ItemBody::Shared(Arc::new(body))
                } else {
                    ItemBody::Declaration(body)
                }
            })
            .collect();
        Self { bodies }
    }
    /// Distinct live storage slabs and retained column bytes, excluding Arc headers.
    pub fn storage_usage(&self) -> (usize, usize) {
        let mut slabs = rustc_hash::FxHashSet::default();
        let mut bytes = 0;
        for body in &self.bodies {
            let storage = &body.as_ref().storage;
            if slabs.insert(Arc::as_ptr(storage)) {
                bytes += storage.bytes();
            }
        }
        (slabs.len(), bytes)
    }
    // Keep at most four shared generations, compacting earlier when dead data
    // dominates live data. Externally held snapshots remain immutable.
    fn compact_generations(&mut self) {
        let mut generations = rustc_hash::FxHashSet::default();
        let mut live = 0;
        let mut allocated = 0;
        for item in &self.bodies {
            if let ItemBody::Shared(b) = item {
                live += b.live_bytes();
                if generations.insert(Arc::as_ptr(&b.storage)) {
                    allocated += b.storage.bytes() - size_of::<Storage>();
                }
            }
        }
        if generations.len() <= 4
            && allocated <= 2 * (live + self.bodies.len() * size_of::<Start>())
        {
            return;
        }
        let mut cols = Columns::default();
        for item in &self.bodies {
            if let ItemBody::Shared(b) = item {
                cols.append(b);
            }
        }
        let storage = cols.freeze();
        let mut index = 0;
        for item in &mut self.bodies {
            if let ItemBody::Shared(b) = item {
                *b = Arc::new(BodyHir {
                    storage: storage.clone(),
                    index,
                    root: b.root,
                    fingerprint: b.fingerprint,
                    eval_fingerprint: b.eval_fingerprint,
                });
                index += 1;
            }
        }
    }
    pub(crate) fn reuse(&mut self, items: &ItemTree, old: &Lowered) {
        let previous: rustc_hash::FxHashMap<_, _> = old
            .items
            .items()
            .iter()
            .filter_map(|(id, h)| Some((h.key, old.hir.shared(id)?)))
            .collect();
        for (id, h) in items.items().iter() {
            if let ItemBody::Shared(new) = &mut self.bodies[id.index()]
                && let Some(&before) = previous.get(&h.key)
                && !Arc::ptr_eq(new, before)
                && new == before
            {
                *new = before.clone();
            }
        }
        self.compact_generations();
    }
}

impl BodyHir {
    /// The low byte stores short block lengths. Zero selects the overflow pool.
    pub(crate) fn block_range(&self, b: Block) -> Option<Slice<HirStmt>> {
        if b.is_empty() {
            return Some(Slice::default());
        }
        let start = (b.0 >> 8) as usize;
        let len = (b.0 & 255) as usize;
        if len == 0 {
            self.long_blocks().get(start.checked_sub(1)?).copied()
        } else {
            Slice::new(start, len).ok()
        }
    }
    /// Resolve a block against its owning statement pool.
    pub fn block(&self, b: Block) -> Option<&[HirStmt]> {
        self.block_range(b)?.get(self.stmts())
    }
}

/// A file-bound, immutable snapshot pairing a session `FileId` with its consistent
/// `ItemTree`, `HirModule`, and `SourceMap` from one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSnapshot {
    file: crate::query::FileId,
    lowered: Arc<Lowered>,
}
impl ModuleSnapshot {
    /// Pair a file identity with a consistent lowered snapshot.
    pub fn new(file: crate::query::FileId, lowered: Arc<Lowered>) -> Self {
        Self { file, lowered }
    }
    /// Bound session file identity.
    pub fn file(&self) -> crate::query::FileId {
        self.file
    }
    /// Position-independent declaration headers.
    pub fn items(&self) -> &ItemTree {
        &self.lowered.items
    }
    /// Immutable typed bodies.
    pub fn hir(&self) -> &HirModule {
        &self.lowered.hir
    }
    /// Source locations for this revision.
    pub fn source_map(&self) -> &SourceMap {
        &self.lowered.source_map
    }
    /// Resolve a stable declaration identity to its current dense item index.
    pub fn item_id(&self, local: LocalDefId) -> Option<ItemId> {
        self.lowered.items.item_id(local)
    }
    /// Resolve a stable declaration identity to its current body.
    pub fn body(&self, local: LocalDefId) -> Option<&BodyHir> {
        self.lowered.hir.body_for(&self.lowered.items, local)
    }
    /// Full declaration span for a stable declaration identity in this revision.
    pub fn item_range(&self, local: LocalDefId) -> Option<TextRange> {
        self.lowered.source_map.item_for(&self.lowered.items, local)
    }
    /// Qualify a local handle against this file-bound snapshot.
    pub fn qualify<T: BodyRecord>(
        &self,
        local: LocalDefId,
        id: Handle<T>,
    ) -> Option<OwnerQualified<T>> {
        let body = self.body(local)?;
        OwnerQualified::from_body(OwnerId::new(self.file, local), body, id)
    }
    /// Resolve a cross-owner handle, rejecting crossed files, missing declarations,
    /// and stale body revisions.
    pub fn resolve<T: BodyRecord>(&self, key: OwnerQualified<T>) -> Option<&T> {
        self.lowered
            .hir
            .resolve(self.file, &self.lowered.items, key)
    }
    /// Resolve the current source span of an owner-qualified record, tracking
    /// shifted declaration indices across insertions and rejecting stale or foreign handles.
    pub fn range<T: Mapped + BodyRecord>(&self, key: OwnerQualified<T>) -> Option<TextRange> {
        self.lowered
            .source_map
            .range_for(self.file, &self.lowered.items, &self.lowered.hir, key)
    }
}

#[cfg(test)]
mod negative_tests {
    use super::*;
    fn reject(edit: impl FnOnce(&mut Storage)) {
        let parsed = fret_syntax::parse(
            r#"@fret(1)
export component Panel(x: Int = 1, inout n: Int = state(2), ...root: Props<Surface>) {
 row(...root<Layout - pad>) @theme(apply: dark, patch: { ink { fg: #fff } }) as export part panel: Skin<Paint> {
  when .hover { opacity: 1 } else { opacity: 0 }
  slot item
  Child {
   export part caption
   fill(v) => slot
  }
  for x in xs key x { frame }
 }
}"#,
        );
        assert!(parsed.is_ok(), "{:?}", parsed.diagnostics());
        let mut module = lower(parsed.cursor()).unwrap();
        module.validate().unwrap();
        let hir = Arc::get_mut(&mut module.hir).unwrap();
        let ItemBody::Shared(ref mut b) = hir.bodies[0] else {
            unreachable!()
        };
        edit(Arc::get_mut(&mut Arc::get_mut(b).unwrap().storage).unwrap());
        assert!(module.validate().is_err());
    }
    #[test]
    fn rejects_corrupt_auxiliary_links() {
        reject(|s| {
            s.exact[0] =
                ExactDigest::Correspondence(DigestOwner::Expr(Handle::new(0).unwrap()), [0; 32])
        });
        reject(|s| s.digests[0].site = DigestSite::Choreography);
        reject(|s| s.attachments[0].kind = AttachmentKind::ThemeApply(Handle::new(0).unwrap()));
        reject(|s| s.slots[0].name = Handle::new(99999));
        reject(|s| s.parts[0].inner = Handle::new(99999));
        reject(|s| s.forwards[0].has_binder_list = true);
        reject(|s| s.forwards[1].explicit_outer = true);
        reject(|s| s.forwards[1].has_binder_list = false);
    }
    #[test]
    fn rejects_detached_adr0029_operands() {
        reject(|s| s.params[1].state_initializer = Handle::new(99999));
        reject(|s| s.caps[1].exclusions = Slice::default());
        reject(|s| s.rules[0].branches = Slice::default());
        reject(|s| s.branches[0].condition = Handle::new(99999));
        reject(|s| s.attachments[0].patch = None);
        reject(|s| s.patches[0].entries = Slice::default());
        reject(|s| s.patch_entries[0].value = ThemePatchValue::Group(Handle::new(0).unwrap()));
    }
}

#[test]
fn generic_inference_walks_deep_synthetic_type_groups() {
    use crate::sema::{TypeArena, types::PrimitiveType};
    let parsed = fret_syntax::parse("@fret(1)\ncomponent Wrap<T>(x: T) { row }");
    let lowered = lower(parsed.cursor()).unwrap();
    let (item, _) = lowered.items.items().iter().next().unwrap();
    let body = lowered.hir.body(item).unwrap();
    let mut cols = Columns::default();
    cols.append(body);
    let mut ty = body.params().values()[0].ty.unwrap();
    for _ in 0..16_384 {
        let block = Block((cols.stmts.len() as u32) << 8 | 1);
        cols.stmts.push(HirStmt::Type(ty));
        ty = Handle::new(cols.types.len()).unwrap();
        cols.types.push(HirType::Group(block, false));
    }
    cols.start.types = cols.types.len() as u32;
    cols.start.stmts = cols.stmts.len() as u32;
    let body = BodyHir {
        storage: cols.freeze(),
        index: 0,
        root: body.root(),
        fingerprint: 0,
        eval_fingerprint: 0,
    };
    let mut arena = TypeArena::new();
    let int = arena.primitive(PrimitiveType::Int);
    let mut bound = Default::default();
    arena.infer_from_hir_type(&body, ty, int, &["T".into()], &mut bound, &|_| None);
    assert_eq!(bound.get("T"), Some(&int));
}

#[test]
fn synthetic_rest_patterns_align_prefix_and_suffix() {
    use crate::{
        MemoryPackageFs, PublicInterfaceModel, hir_emit,
        query::QueryDb,
        sema::{ConstValue, HirResolver, lut::ThemeSkinLut},
    };
    use fret_loader::{MountProfile, SectionKind, verify_fretb_envelope};
    fn project(source: &str, expected: i64, inject: bool) -> (String, Vec<u8>, Vec<u8>) {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
        );
        fs.insert_text("app/main.fret", source);
        let mut db = QueryDb::default();
        let project = db.load_package_graph(&fs, "app", None).unwrap();
        let root = project.root;
        let file = project.files_by_path["app/main.fret"];
        let mut inputs = db.test_inputs(root).unwrap();
        if inject {
            let mut lowered = lower(fret_syntax::parse(source).cursor()).unwrap();
            let (item, _) = lowered.items.items().iter().next().unwrap();
            let original = lowered.hir.body(item).unwrap();
            let mut cols = Columns::default();
            cols.append(original);
            let marker = cols
                .patterns
                .iter_mut()
                .find(|p| matches!(p,HirPattern::Bind(k) if original.text(*k)==Some("gap")))
                .unwrap();
            *marker = HirPattern::Rest;
            let body = BodyHir {
                storage: cols.freeze(),
                index: 0,
                root: original.root(),
                fingerprint: 0,
                eval_fingerprint: 0,
            };
            Arc::get_mut(&mut lowered.hir).unwrap().bodies[item.index()] =
                ItemBody::Shared(Arc::new(body));
            inputs
                .snapshots
                .insert(file, ModuleSnapshot::new(file, Arc::new(lowered)));
        }
        let snapshot = &inputs.snapshots[&file];
        let (item, header) = snapshot.items().items().iter().next().unwrap();
        let owner = OwnerId::new(file, header.key);
        let body = snapshot.hir().body(item).unwrap();
        let expr = body.params().values()[0].default.unwrap();
        let universe = inputs.universe();
        let value = HirResolver::new(&universe).eval_const_expr(
            owner,
            body,
            expr,
            &Default::default(),
            None,
        );
        assert_eq!(value, Some(ConstValue::Int(expected)), "{source}");
        let model = PublicInterfaceModel::from_hir(&inputs, root);
        let entry = model.mounts().next().unwrap().1;
        let digest = entry.parameters["out"]
            .default_fingerprint
            .as_ref()
            .unwrap()
            .splitn(3, ':')
            .nth(2)
            .unwrap();
        assert_ne!(digest, "expression-only");
        let product = hir_emit::encode(root, &inputs, &ThemeSkinLut::default()).unwrap();
        let (_, sections) = verify_fretb_envelope(
            &product.bytes,
            None,
            &MountProfile::default(),
            crate::blake3_128_domain,
            |_, _| false,
        )
        .unwrap();
        let section = |kind| {
            sections
                .iter()
                .flatten()
                .find(|s| s.kind == kind)
                .unwrap()
                .slice(&product.bytes)
                .unwrap()
                .to_vec()
        };
        (
            digest.to_owned(),
            section(SectionKind::FlatExprDag),
            section(SectionKind::StringAndSymPool),
        )
    }
    // The frozen parser admits a rest only in variant payloads. Replace a
    // marker in the arena to exercise the more general HIR directly.
    for (input, pattern, result, expected) in [
        ("1", "gap", "7", 7),
        ("(1, 2, 3)", "(a, gap)", "a", 1),
        ("(1, 2, 3)", "(gap, c)", "c", 3),
        ("(1, 2, 3)", "(a, gap, c)", "a + c", 4),
        ("(1, 2)", "(a, gap, c)", "a + c", 3),
        ("(1, 2, 3, 4)", "(a, gap, c)", "a + c", 5),
        ("(1, 2, 3u64)", "(gap, 3u64)", "9", 9),
        ("(1, 2, 3u64)", "(gap, 2u64)", "9", 0),
    ] {
        let source =
            |expr: &str| format!("@fret(1)\nexport component App(out: Int = {expr}) {{ row }}");
        let expr = format!("match {input} {{ {pattern} => {result}, _ => 0 }}");
        assert_eq!(
            project(&source(&expr), expected, true),
            project(&source(&expected.to_string()), expected, false),
            "{expr}"
        );
    }
}

#[test]
fn deep_skin_predicates_reach_sema_lut_and_lints_on_one_mib() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            use crate::{MemoryPackageFs, query::QueryDb, sema};
            let mut fs = MemoryPackageFs::new();
            fs.insert_text(
                "app/fret.toml",
                "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
            );
            let source = "@fret(1)\nexport skin Deep() { when !.disabled { opacity: 0.5 } }\n";
            fs.insert_text("app/main.fret", source);
            let (mut inputs, root) = QueryDb::editor_inputs(&fs, "app").unwrap();
            let file = *inputs.snapshots.keys().next().unwrap();
            let mut lowered = lower(fret_syntax::parse(source).cursor()).unwrap();
            let (item, header) = lowered
                .items
                .items()
                .iter()
                .find(|(_, h)| h.key.kind == ItemKind::Skin)
                .unwrap();
            let owner = OwnerId::new(file, header.key);
            // Grow the lowered arena past the parser's resource limit. Synthetic
            // expressions have no source spans, like other compiler-created nodes.
            let body = lowered.hir.body(item).unwrap();
            let mut cols = Columns::default();
            cols.append(body);
            let leaf = cols.rules[0].condition;
            let mut condition = leaf;
            let mut append = |expr| {
                let id = Handle::new(cols.exprs.len()).unwrap();
                cols.exprs.push(expr);
                id
            };
            for _ in 0..512 {
                condition = append(HirExpr::Ternary {
                    cond: leaf,
                    then_expr: condition,
                    else_expr: leaf,
                });
                condition = append(HirExpr::Group(condition));
            }
            for _ in 0..512 {
                condition = append(HirExpr::Binary {
                    op: BinaryOp::And,
                    lhs: condition,
                    rhs: leaf,
                });
                condition = append(HirExpr::Group(condition));
            }
            cols.rules[0].condition = condition;
            cols.start.exprs = cols.exprs.len() as u32;
            let replacement = Arc::new(BodyHir {
                storage: cols.freeze(),
                index: 0,
                root: body.root(),
                fingerprint: 0,
                eval_fingerprint: 0,
            });
            Arc::get_mut(&mut lowered.hir).unwrap().bodies[item.index()] =
                ItemBody::Shared(replacement);
            inputs
                .snapshots
                .insert(file, ModuleSnapshot::new(file, Arc::new(lowered)));
            let universe = inputs.universe();
            let table = sema::HirResolver::new(&universe).build_module_item_table(file, root);
            let checked = sema::expr::check_non_component_body(&universe, owner);
            assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
            assert_eq!(
                checked.typed.expr_type_label(condition).as_deref(),
                Some("Bool")
            );
            inputs.typed.insert(owner, Arc::new(checked.typed));
            inputs.tables.insert(file, Arc::new(table));
            let lut = sema::lut::specialize(root, &inputs).unwrap();
            assert_eq!(lut.states[&owner].guards, [(condition, None)]);
            let report = crate::hir_lint::check(root, &inputs, &lut);
            assert!(
                !report
                    .diagnostics()
                    .iter()
                    .any(|d| d.severity == crate::Severity::Error)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
