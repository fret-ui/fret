//! Checked views of the compiler's ABI v1 template and override records.

use std::{collections::BTreeMap, ops::Range};

use fret_loader::{
    BundleRole, DagOwnerKind, LoadError, OP_CONST_SCALAR, ROM_BINDING_LEN, ROM_MOTION_CHOREOGRAPHY,
    ROM_MOTION_ENTER, ROM_MOTION_EXIT, ROM_MOTION_FLIP, ROM_MOTION_FLIP_SCALE, ROM_MOTION_INFINITE,
    ROM_MOTION_KEEP, ROM_MOTION_TRACK_LEN, ROM_MOTION_TRANSITION, ROM_NODE_COMPONENT,
    ROM_NODE_TEXT, RomMotionTiming, RomOwnerHeader, RomRecordTag, RomTree, SafeBytes, SectionKind,
    blake3_64,
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::runtime::{FretBundle, bundle::ConstantValue};

pub(super) const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;
pub(super) const QUOTA: LoadError = LoadError::QuotaExceededFailClosed;
pub(super) const NO_REF: u32 = u32::MAX;

pub(super) use fret_loader::RomRecordTag::{
    Actual as ACTUAL, Actuals as ACTUALS, BindField as BIND_FIELD, Binding as BINDING,
    Body as BODY, Choreo as CHOREO, CommandContext as COMMAND_CONTEXT,
    CompParams as COMPONENT_PARAMS, Component as COMPONENT, ComponentBody as COMPONENT_BODY,
    Computed as COMPUTED, Consume as CONSUME, ContextEntry as CONTEXT_ENTRY,
    ContextMask as CONTEXT_MASK, Directive as DIRECTIVE,
    DirectiveAttachment as DIRECTIVE_ATTACHMENT, Edge as EDGE, EdgeStates as EDGE_STATES,
    ElseHandler as ELSE_HANDLER, ElseNode as ELSE, EmitOp as EMIT, Event as EVENT,
    ExportPart as EXPORT_PART, Extern as EXTERN, FillArg as FILL_ARG, FillSlot as FILL,
    ForNode as FOR, Frame as FRAME, Handler as HANDLER, HandlerArm as HANDLER_ARM,
    Handoff as HANDOFF, IfHandler as IF_HANDLER, IfNode as IF, Keyframes as KEYFRAMES,
    Keymap as KEYMAP, Let as LET, MatchHandler as MATCH_HANDLER, MatchNode as MATCH,
    MotionCue as MOTION_CUE, MotionTarget as MOTION_TARGET, Node as NODE, NodeArm as ARM,
    NodeBody as NODE_BODY, On as ON, Out as OUT, OverridePart as OVERRIDE_PART, Param as PARAM,
    PartSpec as PART, Property as PROPERTY, Provide as PROVIDE, PureAlias as PURE_ALIAS,
    RootSpread as ROOT_SPREAD, SetOp as SET, Skin as SKIN, SkinBody as SKIN_BODY,
    SkinLeafBody as SKIN_LEAF_BODY, SkinParam as SKIN_PARAM, SkinSpread as SKIN_SPREAD,
    Slot as SLOT, SlotArgs as SLOT_ARGS, SlotHeadArg as SLOT_HEAD_ARG, State as STATE,
    Track as TRACK, WhenBlock as WHEN, WrapsClause as WRAPS,
};
pub(super) use fret_loader::{
    ROM_FILL_RELAY as FILL_RELAY, ROM_MOTION_INFINITE as MOTION_INFINITE,
    ROM_MOTION_KEEP as MOTION_KEEP, ROM_NODE_COMPONENT as NODE_COMPONENT,
    ROM_NODE_SECRET as NODE_SECRET, ROM_NODE_TEXT as NODE_TEXT,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub(super) fn take(&mut self, count: usize, width: usize) -> Result<SafeBytes<'a>, LoadError> {
        let (head, tail) = self
            .0
            .split_at_checked(count.checked_mul(width).ok_or(INVALID)?)
            .ok_or(INVALID)?;
        self.0 = tail;
        Ok(SafeBytes::new(head))
    }

    pub(super) fn record(&mut self, width: usize) -> Result<SafeBytes<'a>, LoadError> {
        self.take(1, width)
    }

    pub(super) fn done(self) -> Result<(), LoadError> {
        self.0.is_empty().then_some(()).ok_or(INVALID)
    }
}

pub(super) trait ReadRecord {
    fn byte(self, offset: usize) -> Result<u8, LoadError>;
    fn short(self, offset: usize) -> Result<u16, LoadError>;
    fn word(self, offset: usize) -> Result<u32, LoadError>;
    fn count(self, offset: usize) -> Result<usize, LoadError>;
    fn quad(self, offset: usize) -> Result<u64, LoadError>;
}

impl ReadRecord for SafeBytes<'_> {
    fn byte(self, offset: usize) -> Result<u8, LoadError> {
        self.u8_at(offset).ok_or(INVALID)
    }
    fn short(self, offset: usize) -> Result<u16, LoadError> {
        self.u16_le(offset).ok_or(INVALID)
    }
    fn word(self, offset: usize) -> Result<u32, LoadError> {
        self.u32_le(offset).ok_or(INVALID)
    }
    fn count(self, offset: usize) -> Result<usize, LoadError> {
        Ok(self.word(offset)? as usize)
    }
    fn quad(self, offset: usize) -> Result<u64, LoadError> {
        self.u64_le(offset).ok_or(INVALID)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Binding {
    pub(super) owner_id: u16,
    pub(super) binding_index: u32,
    pub(super) name: u32,
    pub(super) key: super::style::PropKey,
    pub(super) dag: u32,
    pub(super) slot: Option<u16>,
    pub(super) pool: u8,
    pub(super) handle: u32,
}

impl Binding {
    pub(super) fn property_name(self, bundle: &super::FretBundle) -> Option<&str> {
        let name = bundle.string(self.name)?;
        if let Some(key) = self.key.builtin()
            && self.key != super::style::PropKey::read(name)
        {
            return Some(key.as_str());
        }
        Some(name)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub(super) tag: RomRecordTag,
    pub(super) end: usize,
    pub(super) symbol: u32,
    pub(super) handle: u32,
    pub(super) flags: u16,
    pub(super) site_ordinal: u32,
    pub(super) streaming_site: u64,
    pub(super) loop_ordinal: u32,
    pub(super) duplicate_loop: bool,
    refs: Range<usize>,
    payload: Range<usize>,
}

struct SiteScope {
    end: usize,
    path: u64,
    next_child: u32,
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct OutputSite {
    pub(super) ty: u16,
}

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct Owner {
    pub(super) id: u16,
    pub(super) name: u32,
    pub(super) record_bytes: usize,
    pub(super) records: Vec<Record>,
    pub(super) bindings: Vec<Binding>,
    pub(super) outputs: BTreeMap<u16, OutputSite>,
    pub(super) motion: BTreeMap<usize, MotionTrack>,
    pub(super) frames: Vec<KeyframePoint>,
    split_lets: BTreeMap<u32, Vec<super::vm::SplitLet>>,
    words: Vec<u32>,
}

impl Owner {
    fn read(
        bundle: &FretBundle,
        reader: &mut Reader<'_>,
        id: u16,
        name: u32,
        kind: DagOwnerKind,
        bindings: usize,
    ) -> Result<Self, LoadError> {
        let before_records = reader.0.len().checked_sub(4).ok_or(INVALID)?;
        let mut tree = RomTree::new(&mut reader.0, bindings)?;
        let mut records = Vec::new();
        records
            .try_reserve_exact(tree.record_count())
            .map_err(|_| QUOTA)?;
        let mut words = Vec::new();
        let mut outputs = BTreeMap::new();
        let mut site_ordinal = 0;
        let mut row_sites = SmallVec::<[(usize, u32); 4]>::new();
        let mut streaming_scopes = SmallVec::<[SiteScope; 8]>::new();
        let mut root_scope = SiteScope {
            end: tree.record_count(),
            path: 0,
            next_child: 0,
        };
        for index in 0..tree.record_count() {
            while let Some(&(end, outer_ordinal)) = row_sites.last()
                && index >= end
            {
                site_ordinal = outer_ordinal;
                row_sites.pop();
            }
            let record = tree.read_record()?;
            let metadata = matches!(
                record.tag,
                RomRecordTag::WireAttach | RomRecordTag::StateScope | RomRecordTag::ThemePatch
            );
            for string in [record.symbol, record.handle]
                .into_iter()
                .filter(|_| !metadata)
            {
                if string != NO_REF && bundle.string(string).is_none() {
                    return Err(INVALID);
                }
            }
            for port in record.output_ports()? {
                let [name, slot, ty] = port.map(u32::from_le_bytes);
                let slot = u16::try_from(slot).map_err(|_| INVALID)?;
                let ty = u16::try_from(ty).map_err(|_| INVALID)?;
                if bundle.string(name).is_none()
                    || !bundle.is_valid_type(ty)
                    || outputs.insert(slot, OutputSite { ty }).is_some()
                {
                    return Err(INVALID);
                }
            }
            let start = words.len();
            words.extend(
                record
                    .refs
                    .iter()
                    .chain(record.payload)
                    .copied()
                    .map(u32::from_le_bytes),
            );
            let payload_start = start + record.refs.len();
            // Count static sites within their lexical container. Growing one
            // subtree cannot shift the identities of later sibling subtrees.
            let streaming_site = if matches!(
                record.tag,
                NODE | SLOT | FILL | IF | ELSE | MATCH | ARM | FOR
            ) {
                while streaming_scopes
                    .last()
                    .is_some_and(|scope| index >= scope.end)
                {
                    streaming_scopes.pop();
                }
                let parent = streaming_scopes.last_mut().unwrap_or(&mut root_scope);
                let mut path = fret_loader::Blake3Hasher::new();
                path.update(&parent.path.to_le_bytes());
                path.update(&record.tag.to_le_bytes());
                if let Some(handle) = bundle.string(record.handle) {
                    path.update(&[1]);
                    path.update(handle.as_bytes());
                } else {
                    path.update(&[0]);
                    path.update(&parent.next_child.to_le_bytes());
                }
                parent.next_child += 1;
                // The FOR symbol describes duplicate-loop correspondence for
                // normal reload. Streaming uses the container position here
                // and the source/key header when building the loop identity.
                if record.tag != FOR
                    && let Some(symbol) = bundle.string(record.symbol)
                {
                    path.update(&[0]);
                    path.update(symbol.as_bytes());
                }
                let [a, b, c, d, e, f, g, h, ..] = path.finalize();
                let path = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
                if record.end > index + 1 {
                    streaming_scopes.push(SiteScope {
                        end: record.end,
                        path,
                        next_child: 0,
                    });
                }
                path
            } else {
                0
            };
            records.push(Record {
                tag: record.tag,
                end: record.end,
                symbol: record.symbol,
                handle: record.handle,
                flags: record.flags,
                site_ordinal,
                streaming_site,
                loop_ordinal: 0,
                duplicate_loop: false,
                refs: start..payload_start,
                payload: payload_start..words.len(),
            });
            if matches!(record.tag, RomRecordTag::Node | RomRecordTag::Slot) {
                site_ordinal += 1;
            }
            // A loop body mounts in a separate row instance. Its sites must
            // keep their positions when sites outside the loop change, and
            // must not shift the enclosing instance's site ordinals.
            if record.tag == RomRecordTag::ForNode {
                row_sites.push((record.end, site_ordinal));
                site_ordinal = 0;
            }
        }
        let record_bytes = before_records - reader.0.len();
        let bindings: Vec<Binding> = reader
            .take(bindings, ROM_BINDING_LEN)?
            .as_bytes()
            .as_chunks::<ROM_BINDING_LEN>()
            .0
            .iter()
            .enumerate()
            .map(|(binding_index, bytes)| {
                let r = SafeBytes::new(bytes);
                let name = r.word(0)?;
                let key = super::style::PropKey::read(bundle.string(name).ok_or(INVALID)?);
                let dag = r.word(4)?;
                let ty = r.short(10)?;
                let reserved = r.byte(12)?;
                let pool = r.byte(13)?;
                let handle = r.word(16)?;
                let desc = bundle.dag(dag).ok_or(LoadError::InvalidExprDagTopology)?;
                if desc.owner != id || desc.kind != kind || desc.result_ty != ty || reserved != 0 {
                    return Err(INVALID);
                }
                let slot = r.short(8)?;
                Ok(Binding {
                    owner_id: id,
                    binding_index: binding_index as u32,
                    name,
                    key,
                    dag,
                    slot: (slot != u16::MAX).then_some(slot),
                    pool,
                    handle,
                })
            })
            .collect::<Result<_, _>>()?;
        let mut owner = Self {
            id,
            name,
            record_bytes,
            records,
            bindings,
            outputs,
            motion: BTreeMap::new(),
            frames: Vec::new(),
            split_lets: BTreeMap::new(),
            words,
        };
        owner.split_lets = owner.read_split_lets(bundle, kind)?;
        if bundle.reads_scroll_queries() {
            owner.verify_scroll_sinks(bundle)?;
        }
        let mut loop_groups = FxHashMap::<_, SmallVec<[usize; 1]>>::default();
        let mut scopes = SmallVec::<[(usize, usize); 8]>::new();
        for index in 0..owner.records.len() {
            while scopes.last().is_some_and(|&(_, end)| end <= index) {
                scopes.pop();
            }
            let record = &owner.records[index];
            let (tag, end) = (record.tag, record.end);
            match tag {
                RomRecordTag::State => {
                    for binding in owner.refs(record) {
                        owner.state_type(bundle, record, binding).ok_or(INVALID)?;
                    }
                }
                RomRecordTag::ForNode => {
                    let &[_, _, _, _, _, lo, hi] = owner.payload(record) else {
                        return Err(INVALID);
                    };
                    let header = u64::from(lo) | u64::from(hi) << 32;
                    let scope = scopes.last().map(|&(scope, _)| scope);
                    let group = loop_groups.entry((scope, header)).or_default();
                    owner.records[index].loop_ordinal = group.len() as u32;
                    group.push(index);
                }
                _ => {}
            }
            // Nodes establish a parent or slot caller, loops establish a row frame,
            // and fills establish a projection. Branches and slot fallbacks are
            // transparent. Count inactive branches so scoped rebuilds keep ordinals.
            if matches!(tag, NODE | FOR | FILL) && end > index + 1 {
                scopes.push((index, end));
            }
        }
        for group in loop_groups.into_values().filter(|group| group.len() > 1) {
            for index in group {
                owner.records[index].duplicate_loop = true;
            }
        }
        Ok(owner)
    }

    fn verify_scroll_sinks(&self, bundle: &FretBundle) -> Result<(), LoadError> {
        use super::{scroll_queries::fields, style::PropKey};
        use RomRecordTag::{Arg, DirectivePayload};

        let mut parents = SmallVec::<[&Record; 16]>::new();
        let mut scroll_guards = SmallVec::<[usize; 4]>::new();
        for (index, record) in self.records.iter().enumerate() {
            while parents.last().is_some_and(|parent| parent.end <= index) {
                parents.pop();
            }
            while scroll_guards.last().is_some_and(|&end| end <= index) {
                scroll_guards.pop();
            }
            let tag = record.tag;
            let payload = self.payload(record);
            let structural = match tag {
                IF | IF_HANDLER | MATCH | MATCH_HANDLER | ARM | HANDLER_ARM => payload.get(..1),
                FOR => payload.get(..2),
                _ => None,
            };
            if structural.is_some_and(|ids| ids.iter().any(|&id| fields(bundle, id) != 0)) {
                return Err(INVALID);
            }

            let guard = if tag == WHEN {
                payload.first().copied()
            } else {
                None
            };
            if let Some(id) = guard.filter(|&id| fields(bundle, id) != 0) {
                if !parents.last().is_some_and(|parent| {
                    matches!(
                        parent.tag,
                        NODE_BODY | WHEN | OVERRIDE_PART | SKIN_LEAF_BODY
                    )
                }) || !bundle.dag(id).is_some_and(|dag| {
                    dag.owner == self.id && dag.result_ty == fret_loader::TY_BOOL_ID
                }) {
                    return Err(INVALID);
                }
                scroll_guards.push(record.end);
            }
            let guarded = !scroll_guards.is_empty();
            if guarded
                && !matches!(
                    tag,
                    WHEN | PROPERTY
                        | LET
                        | PURE_ALIAS
                        | DIRECTIVE
                        | DIRECTIVE_ATTACHMENT
                        | DirectivePayload
                        | Arg
                )
            {
                return Err(INVALID);
            }
            if guarded
                && tag == DIRECTIVE_ATTACHMENT
                && bundle.string(record.symbol) != Some("material")
            {
                return Err(INVALID);
            }

            for binding in self.all_refs(record) {
                if (!guarded && fields(bundle, binding.dag) == 0)
                    || (matches!(tag, LET | PURE_ALIAS) && fields(bundle, binding.dag) == 0)
                    || (guard == Some(binding.dag) && bundle.string(binding.name) == Some("when"))
                {
                    continue;
                }
                let style = matches!(tag, PROPERTY | ACTUAL)
                    && binding.slot.is_none()
                    && binding
                        .key
                        .builtin()
                        .is_some_and(fret_loader::schema::BuiltinProp::allows_scroll_progress);
                let material = matches!(tag, DirectivePayload | Arg)
                    && parents
                        .iter()
                        .rev()
                        .find(|parent| parent.tag == DIRECTIVE_ATTACHMENT)
                        .is_some_and(|parent| bundle.string(parent.symbol) == Some("material"))
                    && (bundle.string(binding.name) == Some("@material:params")
                        || guarded
                            && binding.key == PropKey::Material
                            && fields(bundle, binding.dag) == 0);
                if !style && !material {
                    return Err(INVALID);
                }
            }
            if record.end > index + 1 {
                parents.push(record);
            }
        }
        Ok(())
    }

    fn named(
        bundle: &FretBundle,
        reader: &mut Reader<'_>,
        kind: DagOwnerKind,
    ) -> Result<Self, LoadError> {
        let owner = RomOwnerHeader::read(&mut reader.0, kind)?;
        if bundle.string(owner.name).is_none() {
            return Err(INVALID);
        }
        Self::read(
            bundle,
            reader,
            owner.id,
            owner.name,
            kind,
            owner.binding_count,
        )
    }

    pub(super) fn children(&self, index: usize) -> impl Iterator<Item = (usize, &Record)> {
        let (mut next, end) = self
            .records
            .get(index)
            .map_or((0, 0), |r| (index + 1, r.end));
        std::iter::from_fn(move || {
            let current = next;
            let child = self.records.get(current).filter(|_| current < end)?;
            next = child.end;
            Some((current, child))
        })
    }

    pub(super) fn refs(&self, record: &Record) -> impl Iterator<Item = Binding> + '_ {
        self.all_refs(record)
            .filter(|binding| binding.key != super::style::PropKey::SplitLet)
    }

    fn all_refs(&self, record: &Record) -> impl Iterator<Item = Binding> + '_ {
        self.words
            .get(record.refs.clone())
            .into_iter()
            .flatten()
            .filter_map(|&id| self.bindings.get(id as usize).copied())
    }

    fn read_split_lets(
        &self,
        bundle: &FretBundle,
        kind: DagOwnerKind,
    ) -> Result<BTreeMap<u32, Vec<super::vm::SplitLet>>, LoadError> {
        use super::{style::PropKey, vm::SplitLet};
        let mut groups = BTreeMap::new();
        let mut slots = FxHashSet::default();
        for record in &self.records {
            let mut chunks = self.all_refs(record).peekable();
            if chunks
                .peek()
                .is_none_or(|binding| binding.key != PropKey::SplitLet)
            {
                if chunks.any(|binding| binding.key == PropKey::SplitLet) {
                    return Err(INVALID);
                }
                continue;
            }
            if kind != DagOwnerKind::AppComponent || !matches!(record.tag, STATE | COMPUTED | OUT) {
                return Err(INVALID);
            }
            let mut group = Vec::new();
            let root = loop {
                let binding = chunks.next().ok_or(INVALID)?;
                let slot = binding.slot.ok_or(INVALID)?;
                if binding.key != PropKey::SplitLet {
                    if chunks.next().is_some() || !slots.insert(slot) {
                        return Err(INVALID);
                    }
                    break binding.dag;
                }
                if !slots.insert(slot)
                    || group
                        .last()
                        .is_some_and(|data: &SplitLet| data.dag >= binding.dag || data.slot >= slot)
                {
                    return Err(INVALID);
                }
                let ty = bundle.dag(binding.dag).ok_or(INVALID)?.result_ty;
                group.push(SplitLet {
                    slot,
                    dag: binding.dag,
                    ty,
                });
            };
            for dag in group
                .iter()
                .map(|chunk| chunk.dag)
                .chain(std::iter::once(root))
            {
                let expression = bundle.dag(dag).ok_or(INVALID)?;
                for source in expression.sources() {
                    if source.opcode == fret_loader::OP_LOAD_STATE
                        && let Ok(index) = group.binary_search_by_key(&source.a, |chunk| chunk.slot)
                        && let Some(chunk) = group.get(index)
                        && (source.b != 0 || source.ty != chunk.ty || dag <= chunk.dag)
                    {
                        return Err(INVALID);
                    }
                }
            }
            if group.last().is_some_and(|chunk| chunk.dag >= root)
                || groups.insert(root, group).is_some()
            {
                return Err(INVALID);
            }
        }
        Ok(groups)
    }

    pub(super) fn payload(&self, record: &Record) -> &[u32] {
        self.words.get(record.payload.clone()).unwrap_or_default()
    }

    /// Returns whether switching a `rom::IF` or `rom::MATCH` branch at `branch`
    /// from `outgoing` to `incoming` is statically guaranteed to produce
    /// disjoint `SiteIdentity::reload` values for all nodes, frames, and loops
    /// during an in-place `ReconcileMode::Update`.
    pub(super) fn has_disjoint_branch_arms(
        &self,
        branch: usize,
        outgoing: u32,
        incoming: u32,
    ) -> bool {
        if outgoing == incoming {
            return false;
        }
        let Some(record) = self.records.get(branch) else {
            return false;
        };
        let valid_arm = |arm: u32| -> Option<Range<usize>> {
            if arm == NO_REF {
                return Some(0..0);
            }
            let start = arm as usize;
            let arm_record = self.records.get(start)?;
            if start <= branch || start >= record.end || arm_record.end > record.end {
                return None;
            }
            match record.tag {
                IF => {
                    let &[_, yes, no] = self.payload(record) else {
                        return None;
                    };
                    (arm == yes || arm == no).then_some(start..arm_record.end)
                }
                MATCH => (arm_record.tag == ARM
                    && self.children(branch).any(|(index, _)| index == start))
                .then_some(start..arm_record.end),
                _ => None,
            }
        };
        let (Some(old_range), Some(new_range)) = (valid_arm(outgoing), valid_arm(incoming)) else {
            return false;
        };
        if !old_range.is_empty()
            && !new_range.is_empty()
            && old_range.start < new_range.end
            && new_range.start < old_range.end
        {
            return false;
        }
        !self.arm_has_frame_handle(old_range) && !self.arm_has_frame_handle(new_range)
    }

    fn arm_has_frame_handle(&self, range: Range<usize>) -> bool {
        let mut i = range.start;
        while i < range.end {
            let record = &self.records[i];
            if record.tag == FOR {
                // Each `for` loop mounts rows in fresh row frames keyed by its
                // unique `loop_identity`, isolating handles inside the body.
                i = record.end.max(i + 1);
                continue;
            }
            if record.handle != NO_REF {
                return true;
            }
            i += 1;
        }
        false
    }

    pub(super) fn state_type(
        &self,
        bundle: &FretBundle,
        record: &Record,
        binding: Binding,
    ) -> Option<u16> {
        let initializer = bundle.dag(binding.dag)?.result_ty;
        let ty = match self.payload(record) {
            [] => initializer,
            &[ty] => u16::try_from(ty).ok()?,
            _ => return None,
        };
        (bundle.is_valid_type(ty) && fret_loader::type_assignable_to_slot(initializer, ty))
            .then_some(ty)
    }

    pub(super) fn directive_bindings(&self, index: usize) -> impl Iterator<Item = Binding> + '_ {
        self.children(index)
            .filter(|(_, record)| record.tag == RomRecordTag::DirectivePayload)
            .flat_map(|(payload, record)| {
                self.refs(record).chain(
                    self.children(payload)
                        .flat_map(|(_, argument)| self.refs(argument)),
                )
            })
    }

    pub(super) fn node_directives(&self, index: usize) -> impl Iterator<Item = (usize, &Record)> {
        self.children(index)
            .filter(|(_, record)| record.tag == ACTUALS)
            .flat_map(|(actuals, _)| self.children(actuals))
            .chain(self.children(index))
            .filter(|(_, record)| record.tag == DIRECTIVE_ATTACHMENT)
    }

    fn link_motion(
        &mut self,
        bundle: &FretBundle,
        mut track: MotionTrack,
    ) -> Result<(), LoadError> {
        let record = self.records.get(track.record).ok_or(INVALID)?;
        if track.flip() {
            self.verify_flip_track(bundle, &track, record)?;
            return self
                .motion
                .insert(track.record, track)
                .is_none()
                .then_some(())
                .ok_or(INVALID);
        }
        if track.flags & ROM_MOTION_CHOREOGRAPHY != 0 {
            if record.tag != RomRecordTag::Track
                || bundle.header().role != BundleRole::App
                || track.key == 0
                || track.transition() != (track.frames == u16::MAX)
                || track.iterations != 1.0
                || track.flags & ROM_MOTION_INFINITE != 0
                || track.restart_dag != NO_REF
                || self.motion.insert(track.record, track).is_some()
            {
                return Err(INVALID);
            }
            return Ok(());
        }
        let directive = if track.transition() {
            "transition"
        } else {
            "animation"
        };
        if record.tag != RomRecordTag::DirectiveAttachment
            || bundle.string(record.symbol) != Some(directive)
        {
            return Err(INVALID);
        }
        for (dag, name) in [
            (track.duration_dag, "duration"),
            (track.delay_dag, "delay"),
            (track.iterations_dag, "iterations"),
            (track.curve_dag, "curve"),
            (track.restart_dag, "restart"),
        ] {
            if dag != NO_REF
                && !self.directive_bindings(track.record).any(|binding| {
                    binding.dag == dag
                        && bundle
                            .string(binding.name)
                            .and_then(|name| name.strip_prefix('@'))
                            .and_then(|name| name.split_once(':'))
                            == Some((directive, name))
                })
            {
                return Err(INVALID);
            }
        }
        if !track.transition() {
            let name = self
                .directive_bindings(track.record)
                .find(|binding| bundle.string(binding.name) == Some("@animation:track"))
                .and_then(|binding| literal_text(bundle, binding.dag))
                .filter(|name| !name.is_empty() && blake3_64(name.as_bytes()) == track.key)
                .ok_or(INVALID)?;
            track.name = Some(SmolStr::new(name));
        }
        if track.key == 0
            || track.transition() != (track.frames == u16::MAX)
            || self.motion.insert(track.record, track).is_some()
        {
            return Err(INVALID);
        }
        Ok(())
    }

    fn verify_flip_track(
        &self,
        bundle: &FretBundle,
        track: &MotionTrack,
        record: &Record,
    ) -> Result<(), LoadError> {
        if bundle.header().role != BundleRole::App
            || self.records[0].tag != COMPONENT
            || record.tag != DIRECTIVE_ATTACHMENT
            || bundle.string(record.symbol) != Some("flip")
        {
            return Err(INVALID);
        }
        let mut seen = 0u8;
        for binding in self.directive_bindings(track.record) {
            let dag = bundle.dag(binding.dag).ok_or(INVALID)?;
            if dag.owner != self.id {
                return Err(INVALID);
            }
            let bit = match bundle.string(binding.name) {
                Some("@flip:duration")
                    if dag.result_ty == fret_loader::TY_DURATION_ID
                        && track.duration_dag == binding.dag =>
                {
                    1
                }
                Some("@flip:curve")
                    if track.curve_dag == binding.dag && valid_flip_curve(bundle, binding.dag) =>
                {
                    2
                }
                Some("@flip:key")
                    if dag.result_ty == fret_loader::TY_STRING_ID
                        && literal_text(bundle, binding.dag).is_some_and(|key| {
                            !key.is_empty() && blake3_64(key.as_bytes()).max(1) == track.key
                        }) =>
                {
                    4
                }
                Some("@flip:mode")
                    if dag.result_ty == fret_loader::TY_U64_ID
                        && literal(bundle, binding.dag).is_some_and(|value| {
                            let mode = if track.flags & ROM_MOTION_FLIP_SCALE == 0 {
                                b"redraw".as_slice()
                            } else {
                                b"scale".as_slice()
                            };
                            value.value == ConstantValue::Bits(blake3_64(mode))
                        }) =>
                {
                    8
                }
                _ => return Err(INVALID),
            };
            if seen & bit != 0 {
                return Err(INVALID);
            }
            seen |= bit;
        }
        if seen & 1 == 0
            || (seen & 2 != 0) != (track.curve_dag != NO_REF)
            || (seen & 4 != 0) != (track.key != 0)
            || seen & 8 == 0 && track.flags & ROM_MOTION_FLIP_SCALE != 0
        {
            return Err(INVALID);
        }
        Ok(())
    }

    fn verify_flip_sites(&self, bundle: &FretBundle) -> Result<(), LoadError> {
        let is_flip = |record: &Record| {
            record.tag == DIRECTIVE_ATTACHMENT && bundle.string(record.symbol) == Some("flip")
        };
        if !self.records.iter().any(is_flip) {
            return Ok(());
        }
        let mut scopes = SmallVec::<[(usize, &Record); 16]>::new();
        let mut flips = FxHashSet::default();
        let mut conflicts = FxHashSet::default();
        let mut spatial_targets = FxHashSet::default();
        for (index, record) in self.records.iter().enumerate() {
            while scopes.last().is_some_and(|(_, parent)| parent.end <= index) {
                scopes.pop();
            }
            if is_flip(record) {
                let parents = match scopes.as_slice() {
                    [parents @ .., (_, actuals)] if actuals.tag == ACTUALS => parents,
                    parents => parents,
                };
                let Some(&(node, _)) = parents.last().filter(|(_, parent)| parent.tag == NODE)
                else {
                    return Err(INVALID);
                };
                if !flips.insert(node) || !self.motion.get(&index).is_some_and(MotionTrack::flip) {
                    return Err(INVALID);
                }
            } else if self
                .motion
                .get(&index)
                .is_some_and(MotionTrack::conflicts_with_flip)
                && let Some(&(index, target)) = scopes
                    .iter()
                    .rev()
                    .find(|(_, parent)| matches!(parent.tag, NODE | MOTION_TARGET))
            {
                if target.tag == NODE {
                    conflicts.insert(index);
                } else {
                    spatial_targets.insert(bundle.string(target.handle).ok_or(INVALID)?);
                }
            }
            if record.end > index + 1 {
                scopes.push((index, record));
            }
        }
        if flips.iter().any(|&node| {
            conflicts.contains(&node)
                || bundle
                    .string(self.records[node].handle)
                    .is_some_and(|h| spatial_targets.contains(h))
        }) {
            return Err(INVALID);
        }
        Ok(())
    }
}

// Follow the verified tuple constructor backwards, including shared scalar registers.
// The tag and steps edge must be literal. Numeric bindings are checked again at playback.
fn valid_flip_curve(bundle: &FretBundle, id: u32) -> bool {
    use fret_loader::{NominalTypeKind, OP_MAKE_COMPOSITE, TY_U64_ID, schema::valid_motion_curve};
    let Some(dag) = bundle.dag(id) else {
        return false;
    };
    if dag.result_ty == TY_U64_ID {
        return literal(bundle, id).is_some_and(|constant| {
            matches!(constant.value,
            ConstantValue::Bits(bits) if valid_motion_curve(&[(constant.ty,Some(bits))]))
        });
    }
    let ty = dag.result_ty;
    if ty & fret_loader::NULLABLE_TYPE_BIT != 0
        || bundle.nominal_kind(ty) != Some(NominalTypeKind::Tuple)
    {
        return false;
    }
    let Some(len @ (3 | 5)) = bundle.child_count(ty) else {
        return false;
    };
    let ops = dag.ops.as_chunks::<8>().0;
    let mut cursor = ops.len();
    let mut registers = [0; 5];
    for slot in (1..usize::from(len)).rev() {
        let Some(&[OP_MAKE_COMPOSITE, flags, a, b, c, d, e, f]) = ops.get(cursor.saturating_sub(1))
        else {
            return false;
        };
        let lhs = u16::from_le_bytes([a, b]);
        registers[slot] = u16::from_le_bytes([c, d]);
        let rhs = u16::from_le_bytes([e, f]);
        if slot == 1 {
            if flags & 7 != 6 || lhs != ty {
                return false;
            }
            registers[0] = registers[1];
            registers[1] = rhs;
        } else {
            if flags & 7 != 3 || usize::from(rhs) != slot {
                return false;
            }
            cursor = usize::from(lhs) + 1;
        }
    }
    let mut fields = [(0, None); 5];
    for slot in 0..len {
        let Some(field_ty) = bundle.child_type(ty, slot) else {
            return false;
        };
        let bits = match ops.get(usize::from(registers[usize::from(slot)])) {
            Some(&[OP_CONST_SCALAR, _, lo, hi, ..]) => {
                let Some(constant) = dag
                    .const_base
                    .checked_add(u32::from(u16::from_le_bytes([lo, hi])))
                    .and_then(|i| bundle.constant(i))
                else {
                    return false;
                };
                let ConstantValue::Bits(bits) = constant.value else {
                    return false;
                };
                if constant.ty != field_ty {
                    return false;
                }
                Some(bits)
            }
            Some(_) => None,
            None => return false,
        };
        fields[usize::from(slot)] = (field_ty, bits);
    }
    valid_motion_curve(&fields[..usize::from(len)])
}

pub(super) fn literal(bundle: &FretBundle, id: u32) -> Option<crate::runtime::bundle::Constant> {
    let dag = bundle.dag(id)?;
    let [[OP_CONST_SCALAR, _, lo, hi, ..]] = dag.ops.as_chunks::<8>().0 else {
        return None;
    };
    bundle.constant(
        dag.const_base
            .checked_add(u32::from(u16::from_le_bytes([*lo, *hi])))?,
    )
}

pub(super) fn literal_text(bundle: &FretBundle, id: u32) -> Option<&str> {
    let ConstantValue::String(text) = literal(bundle, id)?.value else {
        return None;
    };
    let offset = text.byte_offset();
    str::from_utf8(
        bundle
            .text_bytes()
            .get(offset..offset.checked_add(text.len as usize)?)?,
    )
    .ok()
}

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct MotionTrack {
    pub(super) duration_ms: f32,
    pub(super) delay_ms: f32,
    pub(super) iterations: f32,
    pub(super) flags: u16,
    pub(super) key: u64,
    spatial: bool,
    pub(super) frames: u16,
    pub(super) record: usize,
    pub(super) duration_dag: u32,
    pub(super) delay_dag: u32,
    pub(super) iterations_dag: u32,
    pub(super) curve_dag: u32,
    pub(super) restart_dag: u32,
    pub(super) name: Option<SmolStr>,
}

impl MotionTrack {
    fn classify(&mut self, spatial_frames: &FxHashSet<u16>) {
        use fret_loader::schema::AnimProp;
        self.spatial = if self.transition() {
            AnimProp::from_dot_hash(self.key).is_none_or(AnimProp::conflicts_with_flip)
        } else {
            !self.flip() && spatial_frames.contains(&self.frames)
        };
    }

    pub(super) fn conflicts_with_flip(&self) -> bool {
        self.spatial
    }

    pub(super) fn flip(&self) -> bool {
        self.flags & ROM_MOTION_FLIP != 0
    }

    pub(super) fn flip_mode(&self) -> fret_core::FlipMode {
        if self.flags & ROM_MOTION_FLIP_SCALE == 0 {
            fret_core::FlipMode::Redraw
        } else {
            fret_core::FlipMode::Scale
        }
    }

    pub(super) fn choreography(&self) -> bool {
        self.flags & ROM_MOTION_CHOREOGRAPHY != 0
    }

    pub(super) fn transition(&self) -> bool {
        self.flags & ROM_MOTION_TRANSITION != 0
    }

    pub(super) fn exiting(&self) -> bool {
        self.flags & ROM_MOTION_EXIT != 0
    }

    pub(super) fn entering(&self) -> bool {
        self.flags & ROM_MOTION_ENTER != 0
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct KeyframePoint {
    pub(super) record: usize,
    pub(super) position: f32,
}

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct Skin {
    pub(super) owner: u16,
    pub(super) parameters: Vec<SkinParameter>,
    pseudo_mask: u32,
    wide: bool,
    rows: Vec<BTreeMap<u32, bool>>,
    entries: Vec<u16>,
}

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct SkinParameter {
    pub(super) slot: u16,
    pub(super) ty: u16,
    cases: u16,
    discrete: bool,
}

impl Skin {
    pub(super) fn watches_state(&self) -> bool {
        self.pseudo_mask != 0
    }
    pub(super) fn row(
        &self,
        values: &[(u16, crate::UiValue)],
        pseudo: super::style::PseudoBits,
    ) -> Option<&BTreeMap<u32, bool>> {
        let mut variant = 0;
        let mut stride = 1;
        for parameter in &self.parameters {
            let (_, value) = values.iter().find(|(slot, _)| *slot == parameter.slot)?;
            if !parameter.discrete {
                continue;
            }
            let ordinal = match value {
                crate::UiValue::Bool(value) => u16::from(*value),
                crate::UiValue::U64(value) => u16::try_from(*value).ok()?,
                crate::UiValue::Null if parameter.ty & fret_loader::NULLABLE_TYPE_BIT != 0 => {
                    parameter.cases - 1
                }
                _ => return None,
            };
            if ordinal >= parameter.cases {
                return None;
            }
            variant += usize::from(ordinal) * stride;
            stride *= usize::from(parameter.cases);
        }
        let pseudo = pseudo.bits(self.wide);
        let mut mask = self.pseudo_mask;
        let mut state = 0;
        let mut bit = 1;
        while mask != 0 {
            let lowest = mask.isolate_lowest_one();
            if pseudo & lowest != 0 {
                state |= bit;
            }
            mask ^= lowest;
            bit <<= 1;
        }
        let &row = self.entries.get(variant * bit + state)?;
        self.rows.get(usize::from(row))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GlobalTarget {
    Unique(u16, u16),
    Ambiguous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Survivor {
    pub key: (u64, u64),
    pub slot_type: u16,
}

type GlobalIndex = FxHashMap<SmolStr, FxHashMap<(u64, u64), GlobalTarget>>;

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(super) struct Templates {
    pub(super) attachments: super::attachments::Index,
    pub(super) symbol_limit: u32,
    pub(super) owners: BTreeMap<u16, Owner>,
    pub(super) entries: BTreeMap<SmolStr, u16>,
    pub(super) caps: BTreeMap<(u64, u64), u16>,
    pub(super) survivor_keys: FxHashMap<(u16, u16), Survivor>,
    pub(super) global_owners: FxHashMap<u16, u16>,
    pub(super) global_targets: GlobalIndex,
    pub(super) survivors: FxHashMap<(u16, u64, u64), u16>,
    pub(super) globals: Vec<u16>,
    pub(super) skins: BTreeMap<u32, Skin>,
    pub(super) skin_luts: u32,
    spatial_frames: FxHashSet<u16>,
    pub(super) keyframes: u32,
    pub(super) tracks: u32,
}

impl Templates {
    pub(super) fn reads_keyed_table(&self, bundle: &FretBundle, root: u32) -> bool {
        self.contains_opcode(bundle, root, fret_loader::OP_KEYED_LOOKUP)
    }

    pub(super) fn contains_opcode(&self, bundle: &FretBundle, root: u32, opcode: u8) -> bool {
        std::iter::once(root)
            .chain(self.split_lets(bundle, root).iter().map(|chunk| chunk.dag))
            .any(|id| {
                bundle
                    .dag(id)
                    .is_some_and(|dag| dag.ops.as_chunks::<8>().0.iter().any(|op| op[0] == opcode))
            })
    }

    pub(super) fn split_lets(&self, bundle: &FretBundle, dag: u32) -> &[super::vm::SplitLet] {
        bundle
            .dag(dag)
            .and_then(|desc| self.owners.get(&desc.owner))
            .and_then(|owner| owner.split_lets.get(&dag))
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn entry(&self, bundle: &FretBundle, name: &str) -> Option<&Owner> {
        self.entries
            .get(name)
            .and_then(|id| self.owners.get(id))
            .or_else(|| {
                self.owners.values().find(|owner| {
                    owner
                        .records
                        .first()
                        .is_some_and(|record| record.tag == COMPONENT)
                        && bundle.string(owner.name) == Some(name)
                })
            })
    }

    pub(super) fn same_style_sites(&self, other: &Self) -> bool {
        fn same_skin_record(left: &Record, right: &Record) -> bool {
            let Record {
                tag,
                end,
                symbol,
                handle,
                flags,
                site_ordinal,
                streaming_site,
                loop_ordinal,
                duplicate_loop,
                refs,
                payload,
            } = left;
            // Skin `WhenBlock.flags` holds pure cascade/auto-disabled-gate metadata
            // read live from the swapped ROM during presentation projection.
            *tag == right.tag
                && *end == right.end
                && *symbol == right.symbol
                && *handle == right.handle
                && (*tag == RomRecordTag::WhenBlock || *flags == right.flags)
                && *site_ordinal == right.site_ordinal
                && *streaming_site == right.streaming_site
                && *loop_ordinal == right.loop_ordinal
                && *duplicate_loop == right.duplicate_loop
                && *refs == right.refs
                && *payload == right.payload
        }

        self.skin_luts == other.skin_luts
            && self.keyframes == other.keyframes
            && self.tracks == other.tracks
            && self.owners.len() == other.owners.len()
            && self
                .owners
                .iter()
                .zip(&other.owners)
                .all(|((id, left), (next_id, right))| {
                    let same_records = match left.records[0].tag {
                        RomRecordTag::Component => true,
                        RomRecordTag::Skin => {
                            left.records.len() == right.records.len()
                                && left
                                    .records
                                    .iter()
                                    .zip(&right.records)
                                    .all(|(a, b)| same_skin_record(a, b))
                                && left.words == right.words
                                && left.bindings == right.bindings
                        }
                        _ => {
                            left.records == right.records
                                && left.words == right.words
                                && left.bindings == right.bindings
                        }
                    };
                    id == next_id
                        && left.name == right.name
                        && same_records
                        && left.motion.len() == right.motion.len()
                        && left.motion.iter().zip(&right.motion).all(
                            |((site, before), (next, after))| {
                                site == next
                                    && before.flags == after.flags
                                    && before.key == after.key
                                    && before.frames == after.frames
                                    && before.duration_dag == after.duration_dag
                                    && before.delay_dag == after.delay_dag
                                    && before.iterations_dag == after.iterations_dag
                                    && before.curve_dag == after.curve_dag
                                    && before.restart_dag == after.restart_dag
                            },
                        )
                })
    }

    pub(super) fn read(bundle: &FretBundle) -> Result<Self, LoadError> {
        let mut rom = Self {
            attachments: Default::default(),
            symbol_limit: 0,
            owners: BTreeMap::new(),
            entries: BTreeMap::new(),
            caps: BTreeMap::new(),
            survivor_keys: FxHashMap::default(),
            global_owners: FxHashMap::default(),
            global_targets: FxHashMap::default(),
            survivors: FxHashMap::default(),
            globals: Vec::new(),
            skins: BTreeMap::new(),
            skin_luts: 0,
            spatial_frames: FxHashSet::default(),
            keyframes: 0,
            tracks: 0,
        };
        if let Some(section) = bundle.section(SectionKind::TemplateRom) {
            let mut reader = Reader::new(section);
            let header = reader.record(16)?;
            for _ in 0..header.count(0)? {
                let owner = Owner::named(bundle, &mut reader, DagOwnerKind::AppComponent)?;
                for &id in owner.payload(&owner.records[0]) {
                    let name = bundle
                        .string(id)
                        .filter(|name| !name.is_empty())
                        .ok_or(INVALID)?;
                    if rom.entries.insert(name.into(), owner.id).is_some() {
                        return Err(INVALID);
                    }
                }
                rom.insert(owner)?;
            }
            for bytes in reader
                .take(header.count(4)?, 24)?
                .as_bytes()
                .as_chunks::<24>()
                .0
            {
                let r = SafeBytes::new(bytes);
                let caps = r.short(16)?;
                if rom.caps.insert((r.quad(0)?, r.quad(8)?), caps).is_some() {
                    return Err(INVALID);
                }
            }
            for raw in reader
                .take(header.count(8)?, 24)?
                .as_bytes()
                .as_chunks::<24>()
                .0
            {
                let r = SafeBytes::new(raw);
                if rom
                    .survivors
                    .insert((r.short(16)?, r.quad(0)?, r.quad(8)?), r.short(18)?)
                    .is_some()
                {
                    return Err(INVALID);
                }
            }
            for _ in 0..(header.count(12)? & !(fret_loader::TEMPLATE_WIDE_PSEUDO as usize)) {
                let owner = Owner::named(bundle, &mut reader, DagOwnerKind::AppComponent)?;
                rom.globals.push(owner.id);
                rom.insert(owner)?;
            }
            // The compiler emits dependencies before their use, even when a
            // declaration appears later in source or in another module.
            rom.globals.sort_unstable_by_key(|id| {
                let owner = &rom.owners[id];
                owner
                    .refs(&owner.records[0])
                    .next()
                    .map(|binding| binding.dag)
            });
            reader.done()?;
            // Walk each state record once, including component owners with many slots.
            // Type IDs are image-local. The stable key selects a candidate, then the
            // recorded type proves compatibility without searching either owner again.
            let mut keys = FxHashMap::default();
            for (&(owner, name, ty), &slot) in &rom.survivors {
                if keys.insert((owner, slot), (name, ty)).is_some() {
                    return Err(INVALID);
                }
            }
            let globals: FxHashSet<_> = rom.globals.iter().copied().collect();
            for (&id, owner) in &rom.owners {
                if keys.is_empty() {
                    break;
                }
                for record in owner
                    .records
                    .iter()
                    .filter(|r| r.tag == RomRecordTag::State)
                {
                    for binding in owner.refs(record) {
                        let Some(slot) = binding.slot else { continue };
                        let Some(key) = keys.remove(&(id, slot)) else {
                            continue;
                        };
                        let slot_type = owner.state_type(bundle, record, binding).ok_or(INVALID)?;
                        rom.survivor_keys
                            .insert((id, slot), Survivor { key, slot_type });
                        if !globals.contains(&id) {
                            continue;
                        }
                        if rom.global_owners.insert(slot, id).is_some() {
                            return Err(INVALID);
                        }
                        if let Some(module) = bundle.global_module(id) {
                            rom.global_targets
                                .entry(module.into())
                                .or_default()
                                .entry(key)
                                .and_modify(|target| *target = GlobalTarget::Ambiguous)
                                .or_insert(GlobalTarget::Unique(id, slot));
                        }
                    }
                }
            }
            if !keys.is_empty() {
                return Err(INVALID);
            }
        }
        if let Some(section) = bundle.section(SectionKind::SkinAndKeyframe) {
            let mut reader = Reader::new(section);
            let header = reader.record(16)?;
            let kind = match bundle.header().role {
                BundleRole::App => DagOwnerKind::AppSkin,
                BundleRole::Mod => DagOwnerKind::ModSkin,
            };
            for _ in 0..header.count(0)? {
                let owner = Owner::named(bundle, &mut reader, kind)?;
                rom.insert(owner)?;
            }
            rom.tracks = header.word(4)?;
            for track in read_tracks(&mut reader, header.count(4)?, bundle.header().role)? {
                let (id, track) = track?;
                if !track.transition()
                    && !track.flip()
                    && rom
                        .owners
                        .get(&track.frames)
                        .and_then(|owner| owner.records.first())
                        .is_none_or(|record| record.tag != RomRecordTag::Keyframes)
                {
                    return Err(INVALID);
                }
                rom.owners
                    .get_mut(&id)
                    .ok_or(INVALID)?
                    .link_motion(bundle, track)?;
            }
            rom.keyframes = header.word(8)?;
            for raw in reader
                .take(header.count(8)?, 12)?
                .as_bytes()
                .as_chunks::<12>()
                .0
            {
                let r = SafeBytes::new(raw);
                let position = r.f32_le(8).ok_or(INVALID)?;
                let emits = r.short(2)?;
                let record = r.count(4)?;
                let owner = rom.owners.get_mut(&r.short(0)?).ok_or(INVALID)?;
                if owner
                    .records
                    .first()
                    .is_none_or(|record| record.tag != RomRecordTag::Keyframes)
                    || owner
                        .records
                        .get(record)
                        .is_none_or(|record| record.tag != RomRecordTag::Frame)
                {
                    return Err(INVALID);
                }
                if !(0.0..=1.0).contains(&position)
                    || emits
                        != u16::from(
                            owner
                                .children(record)
                                .any(|(_, record)| record.tag == RomRecordTag::EmitOp),
                        )
                    || emits > u16::from(bundle.header().role == BundleRole::App)
                {
                    return Err(LoadError::ModPolicyOrBoundsViolation);
                }
                if owner
                    .frames
                    .last()
                    .is_some_and(|old| (old.position, old.record) >= (position, record))
                {
                    return Err(INVALID);
                }
                owner.frames.push(KeyframePoint { record, position });
            }
            for owner in rom.owners.values().filter(|owner| {
                owner
                    .records
                    .first()
                    .is_some_and(|record| record.tag == RomRecordTag::Skin)
            }) {
                for track in owner.motion.values().filter(|track| !track.transition()) {
                    let frames = rom.owners.get(&track.frames).ok_or(INVALID)?;
                    if frames.frames.iter().any(|point| {
                        frames
                            .children(point.record)
                            .any(|(_, record)| record.tag == RomRecordTag::EmitOp)
                    }) {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
            }
            let word = header.word(12)?;
            let wide = word & fret_loader::SKIN_AND_KEYFRAME_WIDE_LUT_BIT != 0;
            rom.skin_luts = word & !fret_loader::SKIN_AND_KEYFRAME_WIDE_LUT_BIT;
            for _ in 0..rom.skin_luts {
                let (owner, variants, params, rows, entries, pseudo_mask, id) = if wide {
                    let lut = fret_loader::SkinLutHeader::decode_20b(
                        reader
                            .record(fret_loader::SKIN_LUT_WIDE_HEADER_LEN)?
                            .as_bytes(),
                    )?;
                    (
                        lut.owner,
                        lut.variants,
                        lut.param_count,
                        lut.row_count,
                        lut.entry_count,
                        lut.pseudo_mask.bits(),
                        lut.id,
                    )
                } else {
                    let lut = reader.record(16)?;
                    (
                        lut.short(0)?,
                        lut.short(4)?,
                        lut.short(6)?,
                        lut.short(8)?,
                        lut.short(10)?,
                        u32::from(lut.short(2)?),
                        lut.word(12)?,
                    )
                };
                let entry_count = usize::from(entries);
                let row_count = usize::from(rows);
                if !(1..=64).contains(&variants)
                    || (!wide && pseudo_mask >= (1 << 15))
                    || entry_count > 512
                    || entry_count == 0
                    || entry_count > usize::from(variants) << pseudo_mask.count_ones()
                    || row_count > entry_count
                {
                    return Err(INVALID);
                }

                if rom
                    .owners
                    .get(&owner)
                    .and_then(|o| o.records.first())
                    .is_none_or(|r| r.tag != RomRecordTag::Skin)
                {
                    return Err(INVALID);
                }
                let mut product = 1u16;
                let mut parameters = Vec::new();
                for raw in reader
                    .take(usize::from(params), 8)?
                    .as_bytes()
                    .as_chunks::<8>()
                    .0
                {
                    let parameter = SafeBytes::new(raw);
                    let slot = parameter.short(0)?;
                    let ty = parameter.short(2)?;
                    let cases = parameter.short(4)?;
                    let base = ty & !fret_loader::NULLABLE_TYPE_BIT;
                    let discrete_cases = if base == fret_loader::TY_BOOL_ID {
                        Some(2)
                    } else if bundle.nominal_kind(base) == Some(fret_loader::NominalTypeKind::Enum)
                    {
                        let count = bundle
                            .child_count(base)
                            .filter(|&count| count <= 64)
                            .ok_or(INVALID)?;
                        if (0..count).any(|index| bundle.child_type(base, index).is_some()) {
                            return Err(INVALID);
                        }
                        Some(count)
                    } else if (base < fret_loader::FIRST_NOMINAL_TYPE_ID
                        || bundle.nominal_kind(base)
                            == Some(fret_loader::NominalTypeKind::KeyedTable))
                        && bundle.is_valid_type(ty)
                    {
                        None
                    } else {
                        return Err(INVALID);
                    };
                    if discrete_cases == Some(0)
                        || cases != discrete_cases.map_or(1, |n| n + u16::from(base != ty))
                        || parameter.short(6)? != 0
                    {
                        return Err(INVALID);
                    }
                    product = product
                        .checked_mul(cases)
                        .filter(|&n| n <= variants)
                        .ok_or(INVALID)?;
                    parameters.push(SkinParameter {
                        slot,
                        ty,
                        cases,
                        discrete: discrete_cases.is_some(),
                    });
                }
                if product != variants {
                    return Err(INVALID);
                }
                let mut rows = Vec::with_capacity(row_count);
                for _ in 0..row_count {
                    let guards = reader.record(4)?.count(0)?;
                    let mut row = BTreeMap::new();
                    for raw in reader.take(guards, 8)?.as_bytes().as_chunks::<8>().0 {
                        let guard = SafeBytes::new(raw);
                        let id = guard.word(0)?;
                        let evaluate = guard.word(4)?;
                        if evaluate > 1
                            || bundle.dag(id).is_none_or(|dag| {
                                dag.owner != owner || dag.result_ty != fret_loader::TY_BOOL_ID
                            })
                            || row.insert(id, evaluate != 0).is_some()
                        {
                            return Err(INVALID);
                        }
                    }
                    rows.push(row);
                }
                let mut entries = Vec::with_capacity(entry_count);
                for &index in reader.take(entry_count, 2)?.as_bytes().as_chunks::<2>().0 {
                    let index = u16::from_le_bytes(index);
                    if usize::from(index) >= row_count {
                        return Err(INVALID);
                    }
                    entries.push(index);
                }
                if rom
                    .skins
                    .insert(
                        id,
                        Skin {
                            wide,
                            owner,
                            parameters,
                            pseudo_mask,
                            rows,
                            entries,
                        },
                    )
                    .is_some()
                {
                    return Err(INVALID);
                }
            }
            reader.done()?;
        }
        rom.verify_motion_channels(bundle)?;
        rom.symbol_limit = rom.owners.values().fold(0, |limit, owner| {
            let symbols = std::iter::once(owner.name)
                .chain(owner.bindings.iter().map(|binding| binding.name))
                .chain(owner.records.iter().flat_map(|record| {
                    let payload = owner.payload(record);
                    let symbols = match record.tag {
                        RomRecordTag::Component
                        | RomRecordTag::PartSpec
                        | RomRecordTag::ExportPart => payload.iter().step_by(1),
                        RomRecordTag::Event => payload.iter().step_by(2),
                        RomRecordTag::EmitOp if record.flags == 2 => {
                            payload.get(2..).unwrap_or_default().iter().step_by(3)
                        }
                        RomRecordTag::Node if record.flags & ROM_NODE_TEXT == 0 => payload
                            .get(usize::from(record.flags & ROM_NODE_COMPONENT != 0)..)
                            .unwrap_or_default()
                            .iter()
                            .step_by(3),
                        _ => [].iter().step_by(1),
                    };
                    let ids = if matches!(
                        record.tag,
                        RomRecordTag::WireAttach
                            | RomRecordTag::StateScope
                            | RomRecordTag::ThemePatch
                    ) {
                        [record.symbol, NO_REF]
                    } else {
                        [record.symbol, record.handle]
                    };
                    ids.into_iter().chain(symbols.copied())
                }));
            symbols
                .filter(|&id| id != NO_REF)
                .max()
                .map_or(limit, |id| limit.max(id + 1))
        });
        // A presentation-only reload must also preserve names referenced
        // exclusively by the scope and custom controller tables.
        rom.symbol_limit = bundle
            .attachment_symbols()
            .filter(|&id| id != NO_REF)
            .fold(rom.symbol_limit, |limit, id| {
                limit.max(id.saturating_add(1))
            });
        rom.attachments = super::attachments::Index::read(bundle, &rom)?;
        Ok(rom)
    }

    fn verify_motion_channels(&mut self, bundle: &FretBundle) -> Result<(), LoadError> {
        // Resolve channel ownership once after both pools have been linked.
        use fret_loader::schema::AnimProp;
        self.spatial_frames.clear();
        for (&id, owner) in &self.owners {
            if owner.frames.iter().any(|point| {
                owner.children(point.record).any(|(_, record)| {
                    record.tag == PROPERTY
                        && owner.refs(record).any(|binding| {
                            bundle
                                .string(binding.name)
                                .and_then(AnimProp::from_name)
                                .is_none_or(|p| fret_loader::verify_flip_channel(p).is_err())
                        })
                })
            }) {
                self.spatial_frames.insert(id);
            }
        }
        for owner in self.owners.values_mut() {
            for track in owner.motion.values_mut() {
                track.classify(&self.spatial_frames);
            }
            owner.verify_flip_sites(bundle)?;
        }
        Ok(())
    }

    fn insert(&mut self, owner: Owner) -> Result<(), LoadError> {
        if self.owners.insert(owner.id, owner).is_some() {
            return Err(INVALID);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Override {
    pub(super) part: (u64, u64),
    pub(super) caps: u16,
    pub(super) peak: u8,
    pub(super) guards: BTreeMap<u32, OverrideGuard>,
    pub(super) owner: Owner,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct OverrideGuard {
    required: u32,
    forbidden: u32,
    wide: bool,
}

impl OverrideGuard {
    pub(super) fn watches_state(self) -> bool {
        self.required | self.forbidden != 0
    }
    pub(super) fn matches(self, pseudo: super::style::PseudoBits) -> bool {
        let pseudo = pseudo.bits(self.wide);
        pseudo & self.required == self.required && pseudo & self.forbidden == 0
    }
}

pub(super) fn overrides(bundle: &FretBundle, rom: &Templates) -> Result<Vec<Override>, LoadError> {
    let mut reader = Reader::new(bundle.section(SectionKind::ModOverrides).ok_or(INVALID)?);
    let header = reader.record(16)?;
    let mut out = Vec::new();
    for _ in 0..header.count(0)? {
        let r = reader.record(32)?;
        let caps = u16::from(r.byte(16)?);
        let peak = r.byte(17)?;
        let tracks = r.count(28)?;
        let owner_id = r.short(18)?;
        if peak > 4 || usize::from(peak) > tracks || (tracks != 0 && peak == 0) {
            return Err(LoadError::ModPolicyOrBoundsViolation);
        }
        let mut guards = BTreeMap::new();
        let wide = header.word(4)? & fret_loader::MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK != 0;
        for _ in 0..r.count(20)? {
            let (required, forbidden, dag) = if wide {
                let b = fret_loader::ModOverrideGuard::decode_12b(
                    reader
                        .record(fret_loader::MOD_OVERRIDE_GUARD_WIDE_LEN)?
                        .as_bytes(),
                )?;
                (b.required.bits(), b.forbidden.bits(), b.dag)
            } else {
                let b = reader.record(8)?;
                (u32::from(b.short(0)?), u32::from(b.short(2)?), b.word(4)?)
            };
            if (!wide && (required | forbidden) >= (1 << 15))
                || bundle.dag(dag).is_none_or(|dag| {
                    dag.owner != owner_id || dag.result_ty != fret_loader::TY_BOOL_ID
                })
            {
                return Err(INVALID);
            }
            guards.insert(
                dag,
                OverrideGuard {
                    wide,
                    required,
                    forbidden,
                },
            );
        }
        let tracks = read_tracks(&mut reader, tracks, BundleRole::Mod)?;
        let mut owner = Owner::read(
            bundle,
            &mut reader,
            owner_id,
            NO_REF,
            DagOwnerKind::ModOverride,
            r.count(24)?,
        )?;
        for track in tracks {
            let (id, mut track) = track?;
            track.classify(&rom.spatial_frames);
            if id != owner_id {
                return Err(INVALID);
            }
            owner.link_motion(bundle, track)?;
        }
        out.push(Override {
            part: (r.quad(0)?, r.quad(8)?),
            caps,
            peak,
            guards,
            owner,
        });
    }
    reader.done()?;
    Ok(out)
}

fn read_tracks<'a>(
    reader: &mut Reader<'a>,
    count: usize,
    role: BundleRole,
) -> Result<impl Iterator<Item = Result<(u16, MotionTrack), LoadError>> + use<'a>, LoadError> {
    Ok(reader
        .take(count, ROM_MOTION_TRACK_LEN)?
        .as_bytes()
        .as_chunks::<ROM_MOTION_TRACK_LEN>()
        .0
        .iter()
        .map(move |raw| {
            let RomMotionTiming {
                duration_ms,
                delay_ms,
                iterations,
                flags,
            } = RomMotionTiming::decode(raw)?;
            let r = SafeBytes::new(raw);
            let track = MotionTrack {
                duration_ms,
                delay_ms,
                iterations,
                flags,
                key: r.quad(16)?,
                spatial: false,
                frames: r.short(24)?,
                record: r.count(28)?,
                duration_dag: r.word(32)?,
                delay_dag: r.word(36)?,
                iterations_dag: r.word(40)?,
                curve_dag: r.word(44)?,
                restart_dag: r.word(48)?,
                name: None,
            };
            if role == BundleRole::Mod {
                fret_loader::verify_mod_motion_timing(
                    track.duration_ms,
                    track.delay_ms,
                    track.iterations,
                    track.exiting(),
                    track.flags & ROM_MOTION_INFINITE != 0,
                    track.flags & ROM_MOTION_KEEP != 0,
                )?;
            }
            Ok((r.short(14)?, track))
        }))
}

#[cfg(all(test, feature = "source"))]
mod channel_tests {
    use super::*;

    #[test]
    fn linked_verifier_rejects_redirected_geometry_even_with_paint_lifecycle_flags() {
        let bundle=FretBundle::compile_single_module(r#"@fret(1)
            keyframes fade { from { opacity: 0 } to { opacity: 1 } }
            keyframes slide { from { x: 0px } to { x: 10px } }
            export component Main() {
                row {
                    frame @flip(duration: 150ms) @animation(frames: fade, track: "fade", duration: 120ms, phase: .exit)
                    frame @animation(frames: slide, track: "slide", duration: 120ms)
                }
            }"#).unwrap();
        let mut rom = Templates::read(&bundle).unwrap();
        let spatial = rom
            .owners
            .values()
            .flat_map(|o| o.motion.values())
            .find(|track| track.spatial)
            .unwrap()
            .frames;
        let track = rom
            .owners
            .values_mut()
            .flat_map(|o| o.motion.values_mut())
            .find(|track| track.exiting())
            .unwrap();
        assert!(!track.spatial);
        track.frames = spatial;
        assert_eq!(rom.verify_motion_channels(&bundle), Err(INVALID));
    }
}
