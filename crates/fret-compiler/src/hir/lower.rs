//! Single green walk. Tokens and wrapper nodes live only on the reduction stack.
use super::*;
use Control as C;
use Declaration as D;
use HirExpr as E;
use HirStmt as S;
use Motion as M;
use fret_syntax::{BuiltinDirective, GreenCursor, GreenElementRef, SyntaxKind as K, TextRange};
use rustc_hash::{FxHashMap, FxHasher};

use std::{
    hash::{Hash, Hasher},
    io::Write,
    sync::Arc,
};

/// Independent projections produced by a single lowering.
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lowered {
    /// Position-independent declarations.
    pub items: Arc<ItemTree>,
    /// Immutable implementations.
    pub hir: Arc<HirModule>,
    /// Positions in the current snapshot.
    pub source_map: Arc<SourceMap>,
}
/// Lower an entire module. Standalone fragments require their own entry point.
pub fn lower(root: GreenCursor<'_>) -> Result<Lowered, ArenaError> {
    lower_incremental(root, None)
}
// Search by a bounded textual prefix, then verify both exact bytes and stable
// declaration identity. A prefix collision can only cost an extra reduction.
fn prefix(text: &str) -> (usize, u64) {
    (text.len(), hash(&text.as_bytes()[..text.len().min(96)]))
}
pub(crate) fn lower_incremental(
    root: GreenCursor<'_>,
    previous: Option<(&Lowered, &str)>,
) -> Result<Lowered, ArenaError> {
    let mut unchanged = FxHashMap::default();
    if let Some((old, source)) = previous {
        for (id, h) in old.items.items().iter() {
            if let Some(body) = old.hir.shared(id) {
                let span = old.source_map.item(id).ok_or(ArenaError)?;
                let text = source
                    .get(span.start as usize..span.end as usize)
                    .ok_or(ArenaError)?;
                unchanged.insert(prefix(text), (id, h.key, text, body));
            }
        }
    }
    if root.kind() != K::Module {
        return Err(ArenaError);
    }
    let n = root.text().len().min(65536);
    let count = root.children_with_tokens().len().min(8192);
    let mut b = Builder::default();
    let mut scratch = LowerScratch::default();
    let mut parents = Vec::with_capacity(32);
    let mut roots = Vec::with_capacity(count);
    b.cols.reserve(n, count);
    b.map.reserve(n, count);
    b.tree.imports.reserve(count.min(16));
    scratch.stack.reserve(64);
    scratch.references.reserve(32);
    scratch.ancestors.reserve(8);
    scratch.locals.reserve(16);
    scratch.tokens.reserve(n.clamp(256, 4096));
    b.binders.reserve(8);
    b.tree.names.reserve(n / 16);
    // The retained item arena excludes header and trivia. Size it exactly so
    // the final compaction does not reallocate every module's declarations.
    let items = || root.children().filter(|n| n.kind() != K::FretHeader);
    b.tree.items.reserve(items().take(8192).count());
    b.tree.binders.reserve(count);
    b.tree.refs.reserve(n / 12);

    b.interner.reserve(n / 35);
    b.distinct.reserve(16);
    b.ordinals.reserve(count);
    for node in items() {
        let kind = item_kind(node.kind())?;
        if let Some((old, _)) = previous
            && let Some(&(id, key, text, body)) = unchanged.get(&prefix(node.text()))
            && key.kind == kind
            && text == node.text()
            && b.ordinals
                .get(&(kind, key.canonical_name))
                .copied()
                .unwrap_or_default()
                == key.disambiguator
        {
            b.ordinals
                .insert((kind, key.canonical_name), key.disambiguator + 1);
            b.tree.copy_header(&old.items, id, body)?;
            b.map.relocate(&old.source_map, id, node.range())?;
            roots.push((
                body.root(),
                body.fingerprint(),
                body.eval_fingerprint(),
                Some(body.clone()),
            ));
            b.cols.finish_item();
            continue;
        }
        b.reset();
        b.alias = kind == ItemKind::PureAlias;
        scratch.reset();
        let result = scratch.walk(
            &mut b,
            node,
            &mut parents,
            GreenCursor::children_with_tokens,
        )?;
        let Value::Group(fields) = result else {
            return Err(ArenaError);
        };
        scratch.close_locals();
        let content = scratch.content.finish();
        let eval_content = scratch.eval_content.finish();
        b.header(kind, &scratch, eval_content)?;
        roots.push((HirItem { kind, fields }, content, eval_content, None));
        b.cols.finish_item();
        b.map.finish_item(node.range());
    }
    b.tree.retain_reachable_values()?;
    b.tree.items.compact();
    b.tree.binders.compact();
    b.tree.refs.compact();
    b.tree.names.compact();
    b.tree.imports.compact();
    Ok(Lowered {
        items: Arc::new(b.tree),
        hir: Arc::new(HirModule::freeze(b.cols, roots)),
        source_map: Arc::new(b.map.freeze()),
    })
}
fn item_kind(kind: K) -> Result<ItemKind, ArenaError> {
    Ok(match kind {
        K::Component => ItemKind::Component,
        K::Skin => ItemKind::Skin,
        K::Tokens => ItemKind::Tokens,
        K::Theme => ItemKind::Theme,
        K::Struct => ItemKind::Struct,
        K::Enum => ItemKind::Enum,
        K::TypeAlias => ItemKind::TypeAlias,
        K::ConstDecl => ItemKind::Const,
        K::ContextDecl => ItemKind::Context,
        K::FnDecl => ItemKind::Fn,
        K::BusDecl => ItemKind::Bus,
        K::Extern => ItemKind::Extern,
        K::Action => ItemKind::Action,
        K::Keyframes => ItemKind::Keyframes,
        K::Keymap => ItemKind::Keymap,
        K::ModOverride => ItemKind::ModOverride,
        K::State => ItemKind::State,
        K::Computed => ItemKind::Computed,
        K::PureAlias => ItemKind::PureAlias,
        K::Import => ItemKind::Import,
        K::Reexport => ItemKind::Reexport,
        K::Directive => ItemKind::Directive,
        K::ErrorNode => ItemKind::Error,
        _ => return Err(ArenaError),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Contract,
    Search,
    Skip,
}
impl Mode {
    fn child(self, parent: K, k: K) -> Self {
        use Mode::*;
        match self {
            Skip => Skip,
            Search => match k {
                K::Slot
                | K::SlotDelegation
                | K::ExportPart
                | K::ExportSlot
                | K::ExportOn
                | K::Event
                | K::Out
                | K::PartSpec
                | K::StateScope
                | K::RootSpread => Contract,
                _ => Search,
            },
            Contract => match (parent, k) {
                (_, K::PackageVisibility) => Skip,
                (_, K::ComponentBody) | (K::Slot | K::SlotDelegation, K::Body) => Search,
                (
                    _,
                    K::PureBlock
                    | K::SkinBody
                    | K::Frame
                    | K::ModBody
                    | K::ThemeField
                    | K::ThemeGroup,
                ) => Skip,
                (K::FnDecl | K::ConstDecl | K::Out | K::Computed | K::State | K::TokenField, _)
                    if expression(k) =>
                {
                    Skip
                }
                _ => Contract,
            },
        }
    }
}
fn expression(k: K) -> bool {
    matches!(
        k,
        K::LiteralExpr
            | K::NameExpr
            | K::DotEnum
            | K::Query
            | K::Ref
            | K::FmtString
            | K::BinaryExpr
            | K::PrefixExpr
            | K::PostfixField
            | K::PostfixIndex
            | K::CallExpr
            | K::ListExpr
            | K::RecordExpr
            | K::MatchExpr
            | K::TernaryExpr
            | K::ParenExpr
            | K::TupleExpr
    )
}
#[derive(Clone, Copy)]
enum Value<'a> {
    Token(&'a str),
    Stmt(S),
    Arg(HirArg),
    Group(Block),
    Caps(Slice<CapRef>),
    Cap(CapRef),
    Branch(WhenElse),
    Patch(Handle<ThemePatch>),
    Entry(ThemePatchEntry),
    Binding(BindOp, Block),
    Delegate(Option<Symbol>, Block),
    Payload(Slice<HirArg>, bool, Option<Handle<ThemePatch>>),
    Empty,
}
#[derive(Clone, Copy)]
struct Child<'a> {
    k: K,
    span: TextRange,
    v: Value<'a>,
}
impl<'a> Child<'a> {
    fn stmt(&self) -> Option<S> {
        if let Value::Stmt(s) = self.v {
            Some(s)
        } else {
            None
        }
    }
    fn located(&self) -> Option<(S, TextRange)> {
        Some((self.stmt()?, self.span))
    }
    fn expr(&self) -> Option<ExprId> {
        if let Some(S::Expr(id)) = self.stmt() {
            Some(id)
        } else {
            None
        }
    }
    fn name(&self) -> Option<Symbol> {
        match self.stmt()? {
            S::Binder(s) | S::Label(s) => Some(s),
            _ => None,
        }
    }
    fn token(&self) -> Option<&'a str> {
        if let Value::Token(t) = self.v {
            Some(t)
        } else {
            None
        }
    }
}
fn has(c: &[Child], k: K) -> bool {
    c.iter().any(|x| x.k == k)
}
fn word(c: &[Child], text: &str) -> bool {
    c.iter().any(|x| x.token() == Some(text))
}
fn presence(c: &[Child], k: K) -> Presence {
    match c.iter().find(|x| x.k == k).map(|x| x.v) {
        None => Presence::Absent,
        Some(Value::Group(b)) if b.is_empty() => Presence::Empty,
        _ => Presence::NonEmpty,
    }
}
fn hash(data: impl Hash) -> u64 {
    let mut h = FxHasher::default();
    data.hash(&mut h);
    h.finish()
}
#[derive(Default)]
struct Builder<'a> {
    cols: Columns,
    map: Locations,
    tree: ItemTree,
    interner: FxHashMap<&'a str, Symbol>,
    ordinals: FxHashMap<(ItemKind, u64), u32>,
    distinct: rustc_hash::FxHashSet<(&'a str, bool)>,
    distinct_paths: Vec<(usize, usize, bool)>,
    binders: Vec<(&'a str, Option<&'a str>)>,
    import: Option<std::borrow::Cow<'a, str>>,
    alias: bool,
    selection: Option<ImportSelection>,
    visibility: Option<Visibility>,
}
#[derive(Clone, Copy)]
enum RefName<'a> {
    Ident(&'a str),
    Path(usize, usize),
}
impl<'a> RefName<'a> {
    fn as_str<'b>(self, paths: &'b str) -> &'b str
    where
        'a: 'b,
    {
        match self {
            Self::Ident(s) => s,
            Self::Path(start, end) => &paths[start..end],
        }
    }
}
#[derive(Default)]
struct LowerScratch<'a> {
    stack: Vec<Child<'a>>,
    tokens: Vec<u8>,
    capture: usize,
    contract: FxHasher,
    content: FxHasher,
    eval_content: FxHasher,
    params: Vec<&'a str>,
    references: Vec<Read<'a>>,
    ref_paths: String,
    target: Option<u64>,
    pending: Vec<&'a str>,
    defer_pattern: bool,
    definitions: Vec<Definition>,
    ancestors: Vec<Ancestor<'a>>,
    default_text: Vec<u8>,
    default_depth: usize,
    depth: usize,
    root_count: u32,
    flow_shape: FxHasher,
    locals: Vec<Local<'a>>,
}
#[derive(Clone, Copy)]
struct Read<'a> {
    name: RefName<'a>,
    contract: bool,
    value: bool,
    local: Option<usize>,
}
struct Local<'a> {
    name: &'a str,
    definition: Option<usize>,
}
struct Definition {
    digest: u64,
    used: bool,
    edges: std::ops::Range<usize>,
    parent: Option<usize>,
}
struct Ancestor<'a> {
    tag_name: Option<RefName<'a>>,
    kind: K,
    start: usize,
    end: usize,
    stopped: bool,
    transparent: bool,
    has_body: bool,
    tag: Option<u64>,
    def: Option<usize>,
    pending: usize,
}

// Lexical checkpoints for one open green node. Reduced children stay in the
// shared value stack until this node closes.
struct WalkFrame<'a> {
    start: usize,
    scope: usize,
    pending: usize,
    definition: bool,
    shape: bool,
    attribute: bool,
    offset: usize,
    default: bool,
    capture: bool,
    public_default: bool,
    before: FxHasher,
    ref_start: usize,
    ancestor: bool,
    binder: Option<&'a str>,
    source_tok_end: Option<usize>,
    source_ref_end: Option<usize>,
}
struct OpenNode<'a, I> {
    node: GreenCursor<'a>,
    parent: K,
    mode: Mode,
    remaining: I,
    frame: WalkFrame<'a>,
    checkpoint: ChildCheckpoint,
}
struct ChildCheckpoint {
    from: usize,
    child_ref_start: usize,
    pat_pending: usize,
    defer: bool,
    prev_defer: bool,
}
impl<'a> LowerScratch<'a> {
    fn reset(&mut self) {
        self.contract = FxHasher::default();
        self.content = FxHasher::default();
        self.eval_content = FxHasher::default();
        self.tokens.clear();
        self.references.clear();
        self.ref_paths.clear();
        self.params.clear();
        self.root_count = 0;
        self.flow_shape = FxHasher::default();
        self.locals.clear();
        self.definitions.clear();
        self.pending.clear();
        self.defer_pattern = false;
        self.target = None;
    }
    fn in_flow(&self, slice: &[Ancestor<'_>]) -> bool {
        let start = slice
            .iter()
            .rposition(|a| matches!(a.kind, K::Slot | K::SlotDelegation))
            .map_or(0, |i| i + 1);
        slice[start..].iter().all(|a| a.transparent)
    }
    // Local initializers can read earlier declarations only. One reverse pass
    // visits each reachable initializer once, including diamonds of local aliases.
    fn close_locals(&mut self) {
        for read in &self.references {
            if read.contract
                && let Some(id) = read.local
            {
                self.definitions[id].used = true;
            }
        }
        for i in (0..self.definitions.len()).rev() {
            let def = &self.definitions[i];
            if def.used {
                def.digest.hash(&mut self.contract);
                let parent = def.parent;
                let edges = def.edges.clone();
                if let Some(parent) = parent {
                    self.definitions[parent].used = true;
                }
                for r in &mut self.references[edges] {
                    r.contract = true;
                    if let Some(id) = r.local {
                        self.definitions[id].used = true;
                    }
                }
            }
        }
    }
    // The green child iterator has an opaque type. Infer it once at the call
    // site so all declarations reuse one contiguous stack without boxing cursors.
    fn walk<I: Iterator<Item = GreenElementRef<'a>>>(
        &mut self,
        b: &mut Builder<'a>,
        mut n: GreenCursor<'a>,
        parents: &mut Vec<OpenNode<'a, I>>,
        children_of: impl Fn(GreenCursor<'a>) -> I,
    ) -> Result<Value<'a>, ArenaError> {
        let (mut parent, mut mode) = (K::Module, Mode::Contract);
        let mut frame = self.enter_node(n, parent, mode)?;
        let mut children = children_of(n);
        loop {
            let k = n.kind();
            let Some(child) = children.next() else {
                let v = self.finish_node(b, n, parent, mode, frame)?;
                let node = n;
                let Some(saved) = parents.pop() else {
                    return Ok(v);
                };
                n = saved.node;
                parent = saved.parent;
                mode = saved.mode;
                children = saved.remaining;
                frame = saved.frame;
                self.after_child(&mut frame, n.kind(), parent, node, saved.checkpoint)?;
                self.stack.push(Child {
                    k,
                    span: node.range(),
                    v,
                });
                continue;
            };
            let ck = child.kind();
            if ck.is_trivia() {
                if ck == K::DocComment {
                    b.map.anchor(Anchor::DocComment, child.range());
                }
                continue;
            }
            match child {
                GreenElementRef::Token(t) => self.lower_token(b, n, parent, mode, &mut frame, t)?,
                GreenElementRef::Node(node) => {
                    // The parser reports duplicate patch arguments. Discard the
                    // repeated subtree before it can allocate unreachable arena rows.
                    if k == K::DirectivePayload
                        && ck == K::Arg
                        && self.stack[frame.start..]
                            .iter()
                            .any(|c| matches!(c.v, Value::Patch(_)))
                        && node
                            .children_with_tokens()
                            .any(|child| child.kind() == K::ThemePatch)
                    {
                        continue;
                    }
                    let checkpoint = self.before_child(&frame, k, ck)?;
                    parents.push(OpenNode {
                        node: n,
                        parent,
                        mode,
                        remaining: children,
                        frame,
                        checkpoint,
                    });
                    (n, parent, mode) = (node, k, mode.child(k, ck));
                    frame = self.enter_node(n, parent, mode)?;
                    children = children_of(n);
                }
            }
        }
    }

    fn enter_node(
        &mut self,
        n: GreenCursor<'a>,
        parent: K,
        mode: Mode,
    ) -> Result<WalkFrame<'a>, ArenaError> {
        let k = n.kind();
        let start = self.stack.len();
        let scope = self.locals.len();
        let pending = self.pending.len();
        let definition =
            matches!(k, K::Let | K::Consume | K::State | K::Computed) && parent != K::Module;
        let flow = mode == Mode::Search && self.in_flow(&self.ancestors);
        let shape = flow
            && matches!(
                k,
                K::Node
                    | K::NodeBody
                    | K::FillSlot
                    | K::IfNode
                    | K::ElseNode
                    | K::MatchNode
                    | K::NodeArm
                    | K::ForNode
                    | K::Body
            );
        if shape {
            k.hash(&mut self.flow_shape);
        }
        let attribute = matches!(k, K::Actual | K::Property)
            && self.ancestors.last().is_some_and(|a| a.kind == K::Node);
        let offset = self.tokens.len();
        let default = matches!(
            parent,
            K::Param | K::FnParam | K::SkinParam | K::ContextDecl | K::Field
        ) && expression(k);
        if default {
            self.default_text.clear();
            self.default_text.reserve(256);
            self.default_depth = self.depth + 1;
        }
        // Retain framed tokens only while a frozen site or ancestor needs them.
        let capture = definition
            || k == K::DirectiveAttachment
            || attribute
            || k == K::FillSlot
            || parent == K::ModOverride && k == K::Name
            || default
            || matches!(
                k,
                K::ForNode | K::IfNode | K::IfLet | K::MatchNode | K::Slot
            )
            || (k == K::Actuals
                && self
                    .ancestors
                    .last()
                    .is_some_and(|a| a.kind == K::Node && a.has_body && a.transparent))
            || (parent == K::Choreo && expression(k))
            || (parent == K::Node && k == K::Name);
        if capture {
            self.capture += 1;
        }
        self.depth += 1;
        let public_default =
            self.default_depth != 0 && !(self.depth == self.default_depth && k == K::ParenExpr);
        if self.depth == self.default_depth && k == K::ParenExpr {
            self.default_depth += 1;
        }
        if public_default {
            write!(self.default_text, "({k:?}:").map_err(|_| ArenaError)?;
        }
        let before = self.contract.clone();

        let ref_start = self.references.len();
        if mode == Mode::Contract {
            k.hash(&mut self.contract);
        }
        k.hash(&mut self.content);
        k.hash(&mut self.eval_content);
        if matches!(k, K::Node | K::IfNode | K::ForNode | K::MatchNode | K::Slot)
            && parent == K::ComponentBody
        {
            self.root_count += 1;
        }
        let ancestor = matches!(
            k,
            K::IfNode
                | K::ElseNode
                | K::MatchNode
                | K::NodeArm
                | K::Slot
                | K::SlotDelegation
                | K::ForNode
                | K::Node
                | K::FillSlot
        );
        if ancestor {
            self.ancestors.push(Ancestor {
                kind: k,
                start: offset,
                end: offset,
                stopped: false,
                transparent: k != K::Node,
                has_body: k == K::Node && n.children().any(|c| c.kind() == K::NodeBody),
                tag: None,
                tag_name: None,
                def: None,
                pending,
            })
        }
        Ok(WalkFrame {
            start,
            scope,
            pending,
            definition,
            shape,
            attribute,
            offset,
            default,
            capture,
            public_default,
            before,
            ref_start,
            ancestor,
            binder: None,
            source_tok_end: None,
            source_ref_end: None,
        })
    }

    fn lower_token(
        &mut self,
        b: &mut Builder<'a>,
        n: GreenCursor<'a>,
        parent: K,
        mode: Mode,
        frame: &mut WalkFrame<'a>,
        t: fret_syntax::GreenTokenRef<'a>,
    ) -> Result<(), ArenaError> {
        let k = n.kind();
        let ck = t.kind();
        let text = t.text();
        if k == K::ForSource && ck == K::Ident && text == "key" && frame.source_tok_end.is_none() {
            frame.source_tok_end = Some(self.tokens.len());
            frame.source_ref_end = Some(self.references.len());
        }
        if self.capture != 0 {
            let tag = crate::model::tokens::frozen_token_tag!(ck, K);
            if tag == u16::MAX {
                return Err(ArenaError);
            }
            self.tokens.extend_from_slice(&tag.to_le_bytes());
            self.tokens
                .extend_from_slice(&(text.len() as u32).to_le_bytes());
            self.tokens.extend_from_slice(text.as_bytes());
        }
        (ck, text).hash(&mut self.content);
        if frame.public_default {
            let decoded = matches!(ck, K::String | K::Raw)
                .then(|| decode(text))
                .flatten();
            let value = decoded.as_deref().unwrap_or(text);
            let kind = if decoded.is_some() { K::String } else { ck };
            write!(self.default_text, "t{kind:?}:").map_err(|_| ArenaError)?;
            self.default_text
                .extend_from_slice(&(value.len() as u64).to_le_bytes());
            self.default_text.extend_from_slice(value.as_bytes());
        }
        if k == K::TypeParams && ck == K::Ident {
            self.params.push(text)
        }
        // A qualified member can share a spelling with a generic.
        let generic = (ck == K::Ident
            && (k == K::TypeParams
                || k == K::Name && parent == K::TypeExpr && n.text().trim() == text))
            .then(|| self.params.iter().position(|&x| x == text))
            .flatten();
        if let Some(i) = generic {
            (0u8, i).hash(&mut self.eval_content);
        } else {
            (1u8, ck, text).hash(&mut self.eval_content);
        }
        if mode == Mode::Contract
            && !matches!(ck, K::Semicolon)
            && !(matches!(k, K::FnDecl | K::Out | K::Computed) && ck == K::Eq)
        {
            if let Some(i) = generic {
                i.hash(&mut self.contract)
            } else {
                (ck, text).hash(&mut self.contract)
            }
        }
        if !matches!(ck, K::Ident | K::NumCandidate | K::RBracket)
            && matches!(
                k,
                K::BinaryExpr
                    | K::PrefixExpr
                    | K::TernaryExpr
                    | K::Binding
                    | K::PostfixField
                    | K::PostfixIndex
            )
        {
            b.map.anchor(Anchor::Operator, t.range())
        }
        if matches!(text, "export" | "package" | "inout" | "readonly")
            && ck == K::Ident
            && !matches!(k, K::Name | K::SurfaceKey)
            || ck == K::Question && k == K::Param
        {
            b.map.anchor(Anchor::Modifier, t.range())
        }
        self.stack.push(Child {
            k: ck,
            span: t.range(),
            v: Value::Token(text),
        });
        Ok(())
    }

    fn before_child(
        &mut self,
        frame: &WalkFrame<'a>,
        k: K,
        ck: K,
    ) -> Result<ChildCheckpoint, ArenaError> {
        let WalkFrame {
            ancestor,
            offset,
            scope,
            ..
        } = *frame;
        if self.capture == 0 {
            self.tokens.clear();
        }
        let from = self.tokens.len();
        let child_ref_start = self.references.len();
        let pat_pending = self.pending.len();
        if ancestor && matches!(ck, K::Body | K::NodeArm | K::ElseNode | K::IfNode) {
            self.ancestors.last_mut().ok_or(ArenaError)?.stopped = true;
        }
        if k == K::FillSlot && ck == K::SlotDelegation {
            // Include the authored name and payload binders only for delegation.
            self.tokens[offset..from].hash(&mut self.contract);
        }
        // Branch-local bindings are invisible to sibling alternatives.
        if k == K::WhenBlock && ck == K::WhenElse
            || matches!(k, K::IfNode | K::IfHandler) && matches!(ck, K::ElseNode | K::ElseHandler)
        {
            self.locals.truncate(scope);
        }
        let defer = matches!((k, ck), (K::IfLet | K::NodeArm, K::Pattern));
        let prev_defer = self.defer_pattern;
        if defer {
            self.defer_pattern = true;
        }
        Ok(ChildCheckpoint {
            from,
            child_ref_start,
            pat_pending,
            defer,
            prev_defer,
        })
    }

    fn after_child(
        &mut self,
        frame: &mut WalkFrame<'a>,
        k: K,
        parent: K,
        node: GreenCursor<'a>,
        checkpoint: ChildCheckpoint,
    ) -> Result<(), ArenaError> {
        let ck = node.kind();
        let WalkFrame {
            ancestor,
            offset,
            shape,
            ..
        } = *frame;
        let ChildCheckpoint {
            from,
            child_ref_start,
            pat_pending,
            defer,
            prev_defer,
        } = checkpoint;
        if defer {
            self.defer_pattern = prev_defer;
        }
        if matches!(ck, K::Name | K::LocalBind) {
            frame.binder = Some(node.text().trim());
        }
        if self.depth == 2
            && k == K::DirectiveAttachment
            && parent == K::Directive
            && ck == K::SurfaceKey
        {
            self.target = Some(hash(node.text().trim()));
        }
        if k == K::ModOverride && ck == K::Name {
            self.target = Some(hash(&self.tokens[from..]));
        }
        if k == K::Node && ck == K::Name {
            if self.references.len() > child_ref_start
                && self
                    .ancestors
                    .last()
                    .is_some_and(|a| a.has_body && a.transparent)
            {
                let id = self.definitions.len();
                self.definitions.push(Definition {
                    digest: hash(&self.tokens[from..]),
                    used: false,
                    edges: child_ref_start..self.references.len(),
                    parent: None,
                });
                self.ancestors.last_mut().ok_or(ArenaError)?.def = Some(id);
            }
            if shape {
                self.tokens[from..].hash(&mut self.flow_shape);
                if let Some(a) = self.ancestors.last()
                    && a.transparent
                    && let Some(name) = a.tag_name
                {
                    self.references.push(Read {
                        name,
                        contract: true,
                        value: false,
                        local: None,
                    });
                }
            }
        }
        if k == K::Node
            && ck == K::Actuals
            && self
                .ancestors
                .last()
                .is_some_and(|a| a.has_body && a.transparent)
        {
            let prev = self.ancestors.last().and_then(|a| a.def);
            let id = self.definitions.len();
            self.definitions.push(Definition {
                digest: hash(&self.tokens[from..]),
                used: false,
                edges: child_ref_start..self.references.len(),
                parent: prev,
            });
            self.ancestors.last_mut().ok_or(ArenaError)?.def = Some(id);
        }
        if k == K::MatchNode && expression(ck) {
            let id = self.definitions.len();
            self.definitions.push(Definition {
                digest: hash(&self.tokens[from..]),
                used: false,
                edges: child_ref_start..self.references.len(),
                parent: None,
            });
            self.ancestors.last_mut().ok_or(ArenaError)?.def = Some(id);
        }
        if k == K::NodeArm && ck == K::Pattern {
            let match_def = self
                .ancestors
                .iter()
                .rev()
                .find(|a| a.kind == K::MatchNode)
                .and_then(|a| a.def);
            let id = self.definitions.len();
            self.definitions.push(Definition {
                digest: hash(&self.tokens[from..]),
                used: false,
                edges: child_ref_start..self.references.len(),
                parent: match_def,
            });
            for name in self.pending.drain(pat_pending..) {
                if name != "_" {
                    self.locals.push(Local {
                        name,
                        definition: Some(id),
                    });
                }
            }
        }
        if ancestor {
            let a = self.ancestors.last_mut().ok_or(ArenaError)?;
            if !a.stopped {
                if a.start == offset && a.end == offset {
                    a.start = from;
                }
                a.end = self.tokens.len();
            }
            if k == K::Node && ck == K::Name {
                a.tag = Some(hash(&self.tokens[from..]));
            }
        }
        Ok(())
    }

    fn finish_node(
        &mut self,
        b: &mut Builder<'a>,
        n: GreenCursor<'a>,
        parent: K,
        mode: Mode,
        frame: WalkFrame<'a>,
    ) -> Result<Value<'a>, ArenaError> {
        let k = n.kind();
        let span = n.range();
        let WalkFrame {
            start,
            scope,
            pending,
            definition,
            shape,
            attribute,
            offset,
            default,
            capture,
            public_default,
            before,
            ref_start,
            ancestor,
            binder,
            source_tok_end,
            source_ref_end,
        } = frame;
        if public_default {
            self.default_text.push(b')');
        }
        if default {
            self.default_depth = 0;
        }
        self.depth -= 1;
        if ancestor {
            self.ancestors.pop();
        }
        let children = &self.stack[start..];
        if matches!(k, K::Name | K::TokenPath | K::VariantName) {
            let mut first: Option<(&'a str, u32)> = None;
            let mut last_end = 0u32;
            let mut count = 0usize;
            let mut has_turbofish_before_ident = false;
            let mut seen_turbofish = false;
            for ch in children {
                if ch.k == K::Dot {
                    break;
                }
                if ch.k == K::Turbofish {
                    seen_turbofish = true;
                    continue;
                }
                if ch.k == K::Ident
                    && let Some(t) = ch.token()
                {
                    if seen_turbofish {
                        has_turbofish_before_ident = true;
                    }
                    if first.is_none() {
                        first = Some((t, ch.span.start));
                    }
                    last_end = ch.span.end;
                    count += 1;
                }
            }
            if let Some((first_ident, first_start)) = first {
                let qualified = count > 1;
                let ref_name = if !qualified {
                    RefName::Ident(first_ident)
                } else {
                    let rel_start = (first_start - span.start) as usize;
                    let rel_end = (last_end - span.start) as usize;
                    let zero_copy = (!has_turbofish_before_ident)
                        .then(|| n.text().get(rel_start..rel_end))
                        .flatten()
                        .filter(|s| !s.bytes().any(|b| b.is_ascii_whitespace() || b == b'/'));
                    if let Some(slice) = zero_copy {
                        RefName::Ident(slice)
                    } else {
                        let path_start = self.ref_paths.len();
                        let mut wrote = false;
                        for ch in children {
                            if ch.k == K::Dot {
                                break;
                            }
                            if ch.k == K::Ident
                                && let Some(t) = ch.token()
                            {
                                if wrote {
                                    self.ref_paths.push_str("::");
                                }
                                self.ref_paths.push_str(t);
                                wrote = true;
                            }
                        }
                        RefName::Path(path_start, self.ref_paths.len())
                    }
                };
                if k == K::Name && parent == K::Node {
                    if let Some(node) = self.ancestors.last_mut() {
                        node.tag_name = Some(ref_name);
                        if qualified || first_ident.starts_with(char::is_uppercase) {
                            node.transparent = true;
                        }
                    }
                } else if matches!(
                    parent,
                    K::TypeExpr
                        | K::NameExpr
                        | K::CallExpr
                        | K::Query
                        | K::Case
                        | K::WrapsClause
                        | K::Theme
                        | K::SkinSpread
                        | K::Consume
                ) {
                    let is_generic = k == K::Name
                        && parent == K::TypeExpr
                        && !qualified
                        && self.params.contains(&first_ident);
                    if !is_generic {
                        let value = matches!(parent, K::NameExpr | K::CallExpr | K::Query);
                        let local = (parent == K::NameExpr && !qualified)
                            .then(|| self.locals.iter().rev().find(|l| l.name == first_ident))
                            .flatten();
                        if local.is_none() || local.is_some_and(|l| l.definition.is_some()) {
                            self.references.push(Read {
                                name: ref_name,
                                contract: mode == Mode::Contract,
                                value,
                                local: local.and_then(|l| l.definition),
                            });
                        }
                    }
                }
            }
        }
        if k == K::PartSpec && !word(children, "export") {
            self.contract = before;
            self.references.truncate(ref_start);
        } else if matches!(
            k,
            K::Slot
                | K::SlotDelegation
                | K::RootSpread
                | K::ExportPart
                | K::ExportOn
                | K::ExportSlot
                | K::PartSpec
        ) {
            for a in &self.ancestors {
                a.tag.hash(&mut self.contract);
                if let Some(name) = a.tag_name {
                    self.references.push(Read {
                        name,
                        contract: true,
                        value: false,
                        local: None,
                    });
                }
            }
            if k == K::Slot || k == K::SlotDelegation {
                has(children, K::Body).hash(&mut self.contract);
            }
            if k == K::SlotDelegation
                && let Some(id) = self
                    .ancestors
                    .iter()
                    .rev()
                    .find(|a| a.kind == K::Node)
                    .and_then(|a| a.def)
            {
                self.definitions[id].used = true;
            }
        }
        if matches!(k, K::Slot | K::SlotDelegation) && self.in_flow(&self.ancestors) {
            (k, has(children, K::Body)).hash(&mut self.flow_shape);
        }
        if shape {
            if k == K::NodeBody {
                children
                    .iter()
                    .any(|c| c.stmt().is_some())
                    .hash(&mut self.flow_shape);
            } else if k == K::FillSlot {
                (
                    children
                        .iter()
                        .find(|c| c.k == K::SurfaceKey)
                        .and_then(Child::name)
                        .map(|n| b.cols.text(n)),
                    has(children, K::Body),
                    has(children, K::SlotDelegation),
                )
                    .hash(&mut self.flow_shape);
            }
            0xffu8.hash(&mut self.flow_shape);
        }
        if k == K::StateScope {
            k.hash(&mut self.flow_shape);
            self.tokens[offset..].hash(&mut self.flow_shape);
        }
        if k == K::DirectiveAttachment
            && children
                .iter()
                .find_map(Child::name)
                .is_some_and(|n| matches!(b.cols.text(n), "portal" | "portal_host"))
            && self.ancestors.last().is_some_and(|a| a.kind == K::Node)
            && self.in_flow(&self.ancestors[..self.ancestors.len() - 1])
        {
            self.tokens[offset..].hash(&mut self.flow_shape);
        }
        if attribute
            && children
                .iter()
                .find_map(Child::name)
                .is_some_and(|n| b.cols.text(n) == "display")
        {
            let index = self.ancestors.len() - 1;
            if self.in_flow(&self.ancestors[..index]) {
                self.ancestors[index].transparent = true;
                self.tokens[offset..].hash(&mut self.flow_shape);
                for r in &mut self.references[ref_start..] {
                    r.contract = true;
                }
            }
        }
        if matches!(
            k,
            K::PureBlock
                | K::ComponentBody
                | K::WhenBlock
                | K::WhenElse
                | K::NodeBody
                | K::Body
                | K::NodeArm
                | K::ValueArm
                | K::HandlerArm
                | K::ForNode
                | K::IfNode
                | K::IfHandler
                | K::Handler
                | K::FillSlot
                | K::On
        ) {
            self.locals.truncate(scope);
        }
        if k == K::LocalBind && parent == K::LetPattern {
            self.pending.push(n.text().trim());
        }
        if k == K::Case && self.defer_pattern {
            if let Some(name) = binder {
                self.pending.push(name);
            }
        } else if matches!(
            k,
            K::Param | K::FnParam | K::SkinParam | K::FillArg | K::BindField | K::Case
        ) || definition
            || k == K::ForSource
            || k == K::IfLet
        {
            if let Some(name) = binder
                && k != K::Let
            {
                self.pending.push(name);
            }
            let id = if definition {
                let id = self.definitions.len();
                self.definitions.push(Definition {
                    digest: hash(&self.tokens[offset..]),
                    used: false,
                    edges: ref_start..self.references.len(),
                    parent: None,
                });
                Some(id)
            } else if k == K::ForSource {
                let tok_end = source_tok_end.unwrap_or(self.tokens.len());
                let ref_end = source_ref_end.unwrap_or(self.references.len());
                let id = self.definitions.len();
                self.definitions.push(Definition {
                    digest: hash(&self.tokens[offset..tok_end]),
                    used: false,
                    edges: ref_start..ref_end,
                    parent: None,
                });
                Some(id)
            } else if k == K::IfLet {
                let id = self.definitions.len();
                self.definitions.push(Definition {
                    digest: hash(&self.tokens[offset..]),
                    used: false,
                    edges: ref_start..self.references.len(),
                    parent: None,
                });
                Some(id)
            } else if k == K::FillArg {
                self.ancestors
                    .iter()
                    .rev()
                    .find(|a| a.kind == K::Node)
                    .and_then(|a| a.def)
            } else {
                None
            };
            let first = if k == K::ForSource {
                self.ancestors
                    .last()
                    .filter(|a| a.kind == K::ForNode)
                    .map_or(0, |a| a.pending)
            } else {
                pending
            };
            for name in self.pending.drain(first..) {
                if name != "_" {
                    self.locals.push(Local {
                        name,
                        definition: id,
                    });
                }
            }
        }
        let scope_shadowed = k == K::PostfixField && self.locals.iter().any(|l| l.name == "scope");
        let value = b.reduce(k, parent, children, span, scope_shadowed)?;
        if let Some(site) = match k {
            K::ForSource => Some(DigestSite::LoopHeader),
            K::ForNode => Some(DigestSite::Loop),
            _ if default => Some(DigestSite::Default),
            _ if parent == K::Choreo && expression(k) => Some(DigestSite::Choreography),
            _ => None,
        } {
            let owner = match value {
                Value::Stmt(S::Control(_, block)) => DigestOwner::Block(block),
                Value::Stmt(S::Expr(expr)) => {
                    if default {
                        b.cols.exact.push(ExactDigest::PublicDefault(
                            expr,
                            crate::blake3_hash(&self.default_text),
                        ))
                    }
                    DigestOwner::Expr(expr)
                }
                _ => return Err(ArenaError),
            };
            let mut h = crate::Blake3Hasher::new();
            h.update(&self.tokens[offset..]);
            b.cols.digests.push(FrozenSite {
                owner,
                site,
                digest: short(&h),
            });
            if k == K::ForNode {
                use fret_loader::RomRecordTag as Tag;
                for a in self.ancestors.iter().rev() {
                    let tag = match a.kind {
                        K::IfNode => Tag::IfNode,
                        K::ElseNode => Tag::ElseNode,
                        K::NodeArm => Tag::NodeArm,
                        K::MatchNode => Tag::MatchNode,
                        K::Slot => Tag::Slot,
                        _ => break,
                    };
                    let data = &self.tokens[a.start..a.end];
                    h.update(&tag.to_le_bytes());
                    h.update(data);
                    b.cols.digests.push(FrozenSite {
                        owner,
                        site: DigestSite::Ancestor,
                        digest: FrozenSyntaxDigest(crate::blake3_64(data)),
                    });
                }
                b.cols
                    .exact
                    .push(ExactDigest::Correspondence(owner, h.finalize()));
            }
        }
        if capture {
            self.capture -= 1;
        }
        self.stack.truncate(start);
        Ok(value)
    }
}
fn short(h: &crate::Blake3Hasher) -> FrozenSyntaxDigest {
    let [a, b, c, d, e, f, g, h, ..] = h.finalize();
    FrozenSyntaxDigest(u64::from_le_bytes([a, b, c, d, e, f, g, h]))
}
fn intern_str(c: &mut Columns, text: &str) -> Result<Symbol, ArenaError> {
    let id = Handle::new(c.local::<u8>(c.bytes.len())).ok_or(ArenaError)?;
    write_number(
        &mut c.bytes,
        u32::try_from(text.len()).map_err(|_| ArenaError)?,
    );
    c.bytes.extend_from_slice(text.as_bytes());
    Ok(id)
}

impl<'a> Builder<'a> {
    fn reset(&mut self) {
        self.interner.clear();
        self.binders.clear();
        self.import = None;
        self.selection = None;
        self.visibility = None;
    }
    fn intern(&mut self, text: &'a str) -> Result<Symbol, ArenaError> {
        if let Some(id) = self.interner.get(text) {
            return Ok(*id);
        }
        let id = intern_str(&mut self.cols, text)?;
        self.interner.insert(text, id);
        Ok(id)
    }
    fn header(
        &mut self,
        kind: ItemKind,
        s: &LowerScratch<'a>,
        eval_content: u64,
    ) -> Result<(), ArenaError> {
        let tree = &mut self.tree;
        let start = tree.binders.len();
        for &(name, imported) in &self.binders {
            let name = tree.names.extend(name.as_bytes())?;
            let imported = imported
                .map(|x| tree.names.extend(x.as_bytes()))
                .transpose()?;
            tree.binders.alloc(DeclBinder { name, imported })?;
        }
        let binders = Slice::new(start, tree.binders.len() - start)?;
        let import = if let Some(path) = &self.import {
            Some(tree.imports.alloc(ImportSpec {
                path: tree.names.extend(path.as_bytes())?,
                selection: self.selection.unwrap_or(ImportSelection::All),
            })?)
        } else {
            None
        };
        let canonical_name = s.target.unwrap_or_else(|| {
            hash(
                self.binders
                    .first()
                    .map(|x| x.0)
                    .or(self.import.as_deref())
                    .unwrap_or_default(),
            )
        });
        let ordinal = self.ordinals.entry((kind, canonical_name)).or_default();
        let key = ItemKey {
            kind,
            canonical_name,
            disambiguator: *ordinal,
        };
        *ordinal += 1;
        let visibility = self.visibility.unwrap_or(Visibility::Private);
        let first = tree.refs.len();
        let mut count = 0;
        self.distinct.clear();
        self.distinct_paths.clear();
        for contract in [true, false] {
            for read in &s.references {
                if read.local.is_none()
                    && read.contract == contract
                    && (contract || kind.evaluates())
                {
                    let fresh = match read.name {
                        RefName::Ident(text) => self.distinct.insert((text, read.value)),
                        RefName::Path(start, end) => {
                            let text = &s.ref_paths[start..end];
                            if self
                                .distinct_paths
                                .iter()
                                .any(|&(a, b, v)| v == read.value && &s.ref_paths[a..b] == text)
                            {
                                false
                            } else {
                                self.distinct_paths.push((start, end, read.value));
                                true
                            }
                        }
                    };
                    if fresh {
                        let text = read.name.as_str(&s.ref_paths);
                        tree.add_read(text, read.value)?;
                        if !contract && kind == ItemKind::Fn && visibility == Visibility::Private {
                            let name = match read.name {
                                RefName::Ident(t) => match self.interner.get(t) {
                                    Some(&sym) => sym,
                                    None => intern_str(&mut self.cols, t)?,
                                },
                                RefName::Path(..) => intern_str(&mut self.cols, text)?,
                            };
                            self.cols.dependencies.push(if read.value {
                                BodyDependency::Value(name)
                            } else {
                                BodyDependency::Signature(name)
                            });
                        }
                    }
                }
            }
            if contract {
                count = tree.refs.len() - first;
            }
        }

        let references = Slice::new(first, count)?;
        let value_references = Slice::new(first, tree.refs.len() - first)?;
        let flow_shape = s.flow_shape.finish();
        let contract = hash((s.contract.finish(), s.root_count, flow_shape));
        let inputs = InterfaceInputs {
            flow_roots: s.root_count,
            flow_shape,
            generic_arity: s.params.len() as u32,
            contract,
            references,
            implementation: if kind.evaluates() {
                eval_content
            } else {
                contract
            },
            value_references,
        };
        tree.items.alloc(ItemHeader {
            key,
            visibility,
            binders,
            import,
            local_decl_fingerprint: LocalDeclFingerprint(hash((s.contract.finish(), visibility))),
            inputs,
        })?;
        Ok(())
    }
    fn expr(&mut self, e: E, span: TextRange) -> Result<ExprId, ArenaError> {
        self.cols.exprs(&mut self.map, e, span)
    }
    fn declaration_fields(&mut self, k: K, c: &[Child<'a>]) -> Result<Block, ArenaError> {
        let start = self.cols.stmts.len();
        for x in c {
            let stmt = match (k, x.k, x.v) {
                (_, _, Value::Stmt(s)) => s,
                (K::Extern | K::Action, K::Raw | K::String, Value::Token(t)) => {
                    S::HostBinding(self.intern(t)?)
                }
                (K::Extern, K::Ident, Value::Token(t @ "readonly")) => S::Modifier(self.intern(t)?),
                _ => continue,
            };
            self.map.statement(stmt, x.span);
            self.cols.stmts.push(stmt);
        }
        self.finish_block(start)
    }
    fn block(&mut self, c: &[Child<'a>]) -> Result<Block, ArenaError> {
        self.sequence(c.iter().filter_map(Child::located))
    }
    fn sequence(
        &mut self,
        values: impl Iterator<Item = (S, TextRange)>,
    ) -> Result<Block, ArenaError> {
        let start = self.cols.stmts.len();
        for (stmt, span) in values {
            self.map.statement(stmt, span);
            self.cols.stmts.push(stmt);
        }
        self.finish_block(start)
    }
    fn finish_block(&mut self, start: usize) -> Result<Block, ArenaError> {
        if self.cols.stmts.len() == start {
            return Ok(Block::default());
        }
        let len = self.cols.stmts.len() - start;
        let start = self.cols.local::<S>(start);
        if start < 1 << 24 && len <= 255 {
            return Ok(Block((start as u32) << 8 | len as u32));
        }
        self.cols.long_blocks.push(Slice::new(start, len)?);
        let index = self.cols.local::<Slice<S>>(self.cols.long_blocks.len());
        if index >= 1 << 24 {
            return Err(ArenaError);
        }
        Ok(Block((index as u32) << 8))
    }
    fn args(&mut self, c: &[Child<'a>]) -> Result<Slice<HirArg>, ArenaError> {
        let start = self.cols.args.len();
        for child in c {
            let before = self.cols.args.len();
            match child.v {
                Value::Arg(arg) => self.cols.args.push(arg),
                Value::Stmt(S::Expr(e)) => self.cols.args.push(HirArg::Value(e)),
                Value::Token(t) if matches!(child.k, K::FmtText | K::FmtEscape) => {
                    let s = self.intern(t)?;
                    self.cols.args.push(if child.k == K::FmtText {
                        HirArg::Text(s)
                    } else {
                        HirArg::Escape(s)
                    })
                }
                _ => (),
            }
            if before != self.cols.args.len() {
                self.map.anchor(Anchor::Argument, child.span);
            }
        }
        Slice::new(
            self.cols.local::<HirArg>(start),
            self.cols.args.len() - start,
        )
    }
    fn path(
        &mut self,
        c: &[Child<'a>],
        span: TextRange,
        token: bool,
    ) -> Result<ExprId, ArenaError> {
        let start = self.cols.names.len();
        let applications = self.cols.stmts.len();
        for x in c {
            match x.v {
                Value::Token(t) if matches!(x.k, K::Ident | K::String | K::Raw) => {
                    let sym = self.intern(t)?;
                    self.cols.names.push(sym)
                }
                Value::Stmt(S::Label(s)) => self.cols.names.push(s),
                Value::Group(args) => self.cols.stmts.push(S::ApplyAt(
                    u16::try_from(self.cols.names.len() - start).map_err(|_| ArenaError)?,
                    args,
                )),
                _ => (),
            }
        }
        let len = self.cols.names.len() - start;
        let segments = Slice::new(self.cols.local::<Symbol>(start), len)?;
        let value = if self.cols.stmts.len() > applications {
            let arguments = self.finish_block(applications)?;
            E::Specialized(self.cols.paths(
                &mut self.map,
                GenericPath {
                    segments,
                    arguments,
                },
                span,
            )?)
        } else if token {
            E::TokenRef(
                segments,
                u16::try_from(c.iter().filter(|x| x.k == K::ColonColon).count())
                    .map_err(|_| ArenaError)?,
            )
        } else if len == 1 {
            E::Ident(self.cols.names.pop().ok_or(ArenaError)?)
        } else if len == 0 {
            E::Error
        } else {
            E::Path(segments)
        };
        self.expr(value, span)
    }
    fn literal(&mut self, c: &[Child<'a>]) -> Result<Option<Literal>, ArenaError> {
        let Some(x) = c.iter().find(|x| {
            matches!(
                x.k,
                K::Ident | K::NumCandidate | K::String | K::Raw | K::Color
            )
        }) else {
            return Ok(None);
        };
        let t = x.token().ok_or(ArenaError)?;
        use Literal as L;
        Ok(Some(match x.k {
            K::String => L::Str(self.intern(t)?),
            K::Raw => L::RawStr(self.intern(t)?),
            K::Color => L::Color(self.intern(t)?),
            K::Ident if t == "null" => L::Null,
            K::Ident => L::Bool(t == "true"),
            _ => {
                let s = self.intern(t)?;
                if t.ends_with("u64") {
                    L::U64(s)
                } else if t.ends_with(|c: char| c.is_ascii_alphabetic() || c == '%') {
                    L::Length(s)
                } else if t.contains('.') {
                    L::Float(s)
                } else {
                    L::Int(s)
                }
            }
        }))
    }
    fn wire_role(&self, path: ExprId) -> Option<WireRole> {
        let E::Path(range) = self.cols.exprs[self.cols.base::<E>() + path.index()] else {
            return None;
        };
        let &[ns, controller, role] = range.get(&self.cols.names[self.cols.base::<Symbol>()..])?
        else {
            return None;
        };
        if self.cols.text(ns) != "headless" {
            return None;
        }
        WireRole::lookup(self.cols.text(controller), self.cols.text(role))
    }

    // Green-cursor equivalent of Param::state_initializer. Keep the outer call
    // as the digest owner, and borrow its sole positional operand for sema.
    fn state_initializer(&self, id: ExprId) -> Option<ExprId> {
        let exprs = &self.cols.exprs[self.cols.base::<E>()..];
        let E::Call { callee, args } = exprs[id.index()] else {
            return None;
        };
        let E::Ident(name) = exprs[callee.index()] else {
            return None;
        };
        let &[HirArg::Value(value)] = args.get(&self.cols.args[self.cols.base::<HirArg>()..])?
        else {
            return None;
        };
        (self.cols.text(name) == "state").then_some(value)
    }

    fn reduce(
        &mut self,
        k: K,
        parent: K,
        c: &[Child<'a>],
        span: TextRange,
        scope_shadowed: bool,
    ) -> Result<Value<'a>, ArenaError> {
        use Value as V;
        let mut exprs = c.iter().filter_map(Child::expr);
        let mut names = c.iter().filter_map(Child::name);
        let first = names.next();
        let second = names.next();
        let expr = exprs.next();
        let ty = c.iter().find_map(|x| {
            if let S::Type(t) = x.stmt()? {
                Some(t)
            } else {
                None
            }
        });
        let caps = c
            .iter()
            .find_map(|x| if let V::Caps(s) = x.v { Some(s) } else { None });
        let parens = has(c, K::LParen);
        let patch = || {
            c.iter()
                .find_map(|x| if let V::Patch(p) = x.v { Some(p) } else { None })
        };
        let group = c
            .iter()
            .find_map(|x| if let V::Group(s) = x.v { Some(s) } else { None });
        if parent == K::Module {
            if matches!(k, K::Import | K::Reexport) {
                self.import = c
                    .iter()
                    .filter(|x| matches!(x.k, K::String | K::Raw))
                    .find_map(|x| decode(x.token()?));
                if has(c, K::ImportList) {
                    self.selection = Some(ImportSelection::Selective)
                } else if first.is_some() {
                    self.selection = Some(ImportSelection::Namespace)
                }
            }
            let fields = if k == K::ErrorNode {
                self.sequence(
                    c.iter()
                        .filter_map(Child::located)
                        .chain([(S::Error, span)]),
                )?
            } else {
                self.declaration_fields(k, c)?
            };
            return Ok(V::Group(fields));
        }
        if expression(k) {
            let needed = || expr.ok_or(ArenaError);
            let value = match k {
                K::NameExpr => return Ok(V::Stmt(S::Expr(needed()?))),
                K::Query => {
                    let id = needed()?;
                    // Include the leading dollar sign in the expression span.
                    let (col, range) = self.map.spans.last_mut().ok_or(ArenaError)?;
                    if *col != HirExpr::COLUMN {
                        return Err(ArenaError);
                    }
                    *range = span;
                    return Ok(V::Stmt(S::Expr(id)));
                }
                K::LiteralExpr => self.literal(c)?.map_or(E::Error, E::Literal),
                K::Ref => {
                    if let Some(t) = c.iter().find(|x| x.k == K::Ident).and_then(Child::token) {
                        E::HandleRef(self.intern(t)?)
                    } else {
                        E::Error
                    }
                }
                K::DotEnum => {
                    let name = self.intern(
                        c.iter()
                            .find(|x| x.k == K::Ident)
                            .and_then(Child::token)
                            .unwrap_or_default(),
                    )?;
                    E::DotMember {
                        name,
                        has_argument_list: parens,
                        args: self.args(c)?,
                    }
                }
                K::PrefixExpr => E::Unary {
                    op: if has(c, K::Bang) {
                        UnaryOp::Not
                    } else {
                        UnaryOp::Negate
                    },
                    expr: needed()?,
                },
                K::BinaryExpr => E::Binary {
                    op: c.iter().find_map(|x| binary(x.k)).ok_or(ArenaError)?,
                    lhs: needed()?,
                    rhs: exprs.next().ok_or(ArenaError)?,
                },
                K::TernaryExpr => E::Ternary {
                    cond: needed()?,
                    then_expr: exprs.next().ok_or(ArenaError)?,
                    else_expr: exprs.next().ok_or(ArenaError)?,
                },
                K::PostfixField => E::Field {
                    base: needed()?,
                    field: self.intern(
                        c.iter()
                            .find(|x| matches!(x.k, K::Ident | K::NumCandidate))
                            .and_then(Child::token)
                            .unwrap_or_default(),
                    )?,
                    optional: has(c, K::QuestionDot),
                    scope_shadowed,
                },
                K::PostfixIndex => E::Index {
                    base: needed()?,
                    index: exprs.next().ok_or(ArenaError)?,
                    optional: has(c, K::QuestionDot),
                },
                K::CallExpr => E::Call {
                    callee: needed()?,
                    args: self.args(&c[1..])?,
                },
                K::ParenExpr => E::Group(needed()?),
                K::TupleExpr => E::Tuple(self.args(c)?),
                K::ListExpr => E::List(self.args(c)?),
                K::RecordExpr => E::Record(self.args(c)?),
                K::FmtString => E::FmtString(self.args(c)?),
                K::MatchExpr => E::Match {
                    input: needed()?,
                    arms: self.sequence(
                        c.iter()
                            .filter(|x| x.k == K::ValueArm)
                            .filter_map(Child::located),
                    )?,
                },
                _ => return Err(ArenaError),
            };
            let expr = self.expr(value, span)?;
            if let E::DotMember { name, .. } = value
                && let Some(hint) = candidate(self.cols.text(name))
            {
                self.cols.candidates.push(Candidate { expr, hint });
            }
            return Ok(V::Stmt(S::Expr(expr)));
        }
        let binding = if has(c, K::Bind) {
            BindOp::Writable
        } else if has(c, K::BindForward) {
            BindOp::Forward
        } else {
            BindOp::Value
        };
        let s = match k {
            K::ErrorNode
                if matches!(
                    parent,
                    K::Arg
                        | K::ThemePatchEntry
                        | K::Actual
                        | K::Binding
                        | K::Property
                        | K::ListExpr
                        | K::CallExpr
                        | K::PrefixExpr
                        | K::BinaryExpr
                        | K::TernaryExpr
                ) =>
            {
                S::Expr(self.expr(E::Error, span)?)
            }
            K::ErrorNode if c.iter().any(|x| x.stmt().is_some()) => S::Control(
                C::Scope,
                self.sequence(
                    c.iter()
                        .filter_map(Child::located)
                        .chain([(S::Error, span)]),
                )?,
            ),
            K::ErrorNode => S::Error,
            K::PackageVisibility => {
                self.visibility = Some(if parens {
                    Visibility::Package
                } else {
                    Visibility::Public
                });
                return Ok(V::Stmt(S::Visibility(self.visibility.ok_or(ArenaError)?)));
            }
            K::ImportList => return Ok(V::Empty),
            K::ImportItem => {
                let mut names = c.iter().filter(|x| x.k == K::Name);
                if let Some(original) = names.next() {
                    let local = names.next().unwrap_or(original);
                    self.map.anchor(Anchor::DeclBinder, local.span);
                    self.binders
                        .push((local.token().ok_or(ArenaError)?, original.token()));
                }
                return Ok(V::Empty);
            }
            K::Name if matches!(parent, K::Node | K::TypeExpr) && c.len() == 1 => {
                S::Label(self.intern(c[0].token().unwrap_or_default())?)
            }
            K::Name | K::VariantName | K::TokenPath
                if matches!(
                    parent,
                    K::Node
                        | K::TypeExpr
                        | K::CallExpr
                        | K::NameExpr
                        | K::WrapsClause
                        | K::Query
                        | K::ThemePatchEntry
                        | K::SkinSpread
                        | K::Case
                        | K::Writable
                        | K::Provide
                        | K::EmitOp
                        | K::Track
                        | K::EdgeState
                        | K::ModOverride
                ) =>
            {
                S::Expr(self.path(c, span, k == K::TokenPath)?)
            }
            K::Name | K::LocalBind | K::SurfaceKey | K::TokenKey | K::EventKey => {
                let text = c.iter().find_map(Child::token).unwrap_or_default();
                if matches!(parent, K::ImportItem) {
                    self.map.anchor(Anchor::Binder, span);
                    return Ok(V::Token(text));
                }
                if k == K::Name
                    && item_kind(parent).is_ok()
                    && (self.binders.is_empty() || parent == K::Tokens)
                    || k == K::LocalBind && parent == K::LetPattern && self.alias && text != "_"
                {
                    self.map.anchor(Anchor::DeclBinder, span);
                    self.binders.push((text, None));
                }
                if k == K::Name && matches!(parent, K::Theme | K::Consume) && c.len() > 1 {
                    return Ok(V::Stmt(S::Expr(self.path(c, span, false)?)));
                }
                let name = self.intern(text)?;
                if matches!(k, K::SurfaceKey | K::TokenKey | K::EventKey) {
                    self.map.anchor(Anchor::Key, span);
                    S::Label(name)
                } else {
                    self.map.anchor(Anchor::Binder, span);
                    S::Binder(name)
                }
            }
            K::TypeParams => {
                let begin = self.cols.stmts.len();
                for x in c.iter().filter(|x| x.k == K::Ident) {
                    let s = self.intern(x.token().ok_or(ArenaError)?)?;
                    self.map.anchor(Anchor::Binder, x.span);
                    self.map.statement(S::Generic(s), x.span);
                    self.cols.stmts.push(S::Generic(s));
                }
                S::Declare(D::Parameter, self.finish_block(begin)?)
            }
            K::RootCapability => {
                let start = self.cols.names.len();
                self.cols.names.extend(
                    c.iter()
                        .filter(|x| x.k == K::SurfaceKey)
                        .filter_map(Child::name),
                );
                return Ok(V::Cap(CapRef {
                    name: first.ok_or(ArenaError)?,
                    exclusions: Slice::new(
                        self.cols.local::<Symbol>(start),
                        self.cols.names.len() - start,
                    )?,
                }));
            }
            K::TypeArgs
                if matches!(
                    parent,
                    K::Param | K::PartSpec | K::ExportPart | K::RootSpread
                ) =>
            {
                let begin = self.cols.caps.len();
                for x in c {
                    if let V::Cap(cap) = x.v {
                        self.cols.caps(&mut self.map, cap, x.span)?;
                    } else if let Some(name) = x.name() {
                        self.cols.caps(
                            &mut self.map,
                            CapRef {
                                name,
                                exclusions: Slice::default(),
                            },
                            x.span,
                        )?;
                    }
                }
                return Ok(V::Caps(Slice::new(
                    self.cols.local::<CapRef>(begin),
                    self.cols.caps.len() - begin,
                )?));
            }
            K::TypeArgs | K::TupleType | K::ParenType => return Ok(V::Group(self.block(c)?)),
            K::Turbofish => return Ok(V::Group(group.unwrap_or_default())),
            K::TypeExpr => {
                let nullable = has(c, K::Question);
                let t = if has(c, K::TupleType) {
                    HirType::Tuple(group.unwrap_or_default(), nullable)
                } else if has(c, K::ParenType) {
                    HirType::Group(group.unwrap_or_default(), nullable)
                } else if let Some(path) =
                    first.map(Nominal::Name).or_else(|| expr.map(Nominal::Path))
                {
                    HirType::Named {
                        path,
                        args: group.unwrap_or_default(),
                        nullable,
                    }
                } else {
                    HirType::Error
                };
                S::Type(self.cols.types(&mut self.map, t, span)?)
            }
            K::ThemePatchEntry => {
                let value = match patch() {
                    Some(p) => ThemePatchValue::Group(p),
                    None => ThemePatchValue::Expr(exprs.next().ok_or(ArenaError)?),
                };
                return Ok(V::Entry(ThemePatchEntry {
                    path: expr.ok_or(ArenaError)?,
                    has_dollar: has(c, K::Dollar),
                    value,
                }));
            }
            K::ThemePatch => {
                let start = self.cols.patch_entries.len();
                for x in c {
                    if let V::Entry(entry) = x.v {
                        self.cols.patch_entries(&mut self.map, entry, x.span)?;
                    }
                }
                let entries = Slice::new(
                    self.cols.local::<ThemePatchEntry>(start),
                    self.cols.patch_entries.len() - start,
                )?;
                return Ok(V::Patch(self.cols.patches(
                    &mut self.map,
                    ThemePatch { entries },
                    span,
                )?));
            }
            K::Arg if let Some(p) = patch() => return Ok(V::Patch(p)),
            K::Arg
            | K::RecordField
            | K::ListSpread
            | K::RecordSpread
            | K::VirtualOpt
            | K::DeprecatedField
            | K::Interpolation => {
                let e = if let Some(id) = expr {
                    id
                } else {
                    let lit = self.literal(c)?.map_or(E::Error, E::Literal);
                    self.expr(lit, span)?
                };
                return Ok(V::Arg(match k {
                    K::ListSpread | K::RecordSpread => HirArg::Spread(e),
                    K::Interpolation => HirArg::Interpolate(
                        e,
                        c.iter()
                            .find(|x| x.k == K::FmtPrecision)
                            .and_then(Child::token)
                            .map(|t| self.intern(t))
                            .transpose()?,
                    ),
                    _ => first.map_or(HirArg::Value(e), |n| HirArg::Named(n, e)),
                }));
            }
            K::DirectivePayload => return Ok(V::Payload(self.args(c)?, parens, patch())),
            K::DirectiveAttachment | K::DeclSuffix => {
                let name = first.ok_or(ArenaError)?;
                let (args, has_argument_list, patch) = c
                    .iter()
                    .find_map(|x| {
                        if let V::Payload(a, p, patch) = x.v {
                            Some((a, p, patch))
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                let kind = match BuiltinDirective::from_name(self.cols.text(name)) {
                    Some(BuiltinDirective::Theme) => args
                        .get(&self.cols.args[self.cols.base::<HirArg>()..])
                        .and_then(|args| {
                            args.iter().find_map(|a| match a {
                                HirArg::Named(key, e) if self.cols.text(*key) == "apply" => {
                                    Some(AttachmentKind::ThemeApply(*e))
                                }
                                _ => None,
                            })
                        })
                        .unwrap_or(AttachmentKind::Directive(BuiltinDirective::Theme)),
                    Some(d) => AttachmentKind::Directive(d),
                    None => AttachmentKind::Unknown(name),
                };
                let wire = match kind {
                    AttachmentKind::Directive(BuiltinDirective::Wire) => {
                        match args.get(&self.cols.args[self.cols.base::<HirArg>()..]) {
                            Some(&[HirArg::Value(id)]) => self.wire_role(id),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let container = match parent {
                    K::Actuals => Container::InsideActuals,
                    K::Directive => Container::Standalone,
                    K::ForSource => Container::LoopSource,
                    _ if k == K::DeclSuffix => Container::Declaration,
                    _ => Container::TrailingDirective,
                };
                let id = self.cols.attachments(
                    &mut self.map,
                    Attachment {
                        kind,
                        patch,
                        wire,
                        container,
                        args,
                        has_argument_list,
                    },
                    span,
                )?;
                if k == K::DeclSuffix {
                    S::Suffix(id)
                } else {
                    S::Attach(id)
                }
            }
            K::Directive => c.iter().find_map(Child::stmt).ok_or(ArenaError)?,

            K::Actuals | K::NodeBody => {
                self.map.anchor(
                    if k == K::Actuals {
                        Anchor::Actuals
                    } else {
                        Anchor::NodeBody
                    },
                    span,
                );
                return Ok(V::Group(self.block(c)?));
            }
            K::Node => {
                let children = self.sequence(c.iter().filter_map(|x| {
                    Some((
                        match x.v {
                            V::Group(s) => Some(S::Control(
                                if x.k == K::Actuals {
                                    C::Actuals
                                } else {
                                    C::Scope
                                },
                                s,
                            )),
                            V::Stmt(S::Expr(_) | S::Label(_)) => None,
                            _ => x.stmt(),
                        }?,
                        x.span,
                    ))
                }))?;
                let tag = first
                    .map(Nominal::Name)
                    .or_else(|| expr.map(Nominal::Path))
                    .ok_or(ArenaError)?;
                let handle = if first.is_some() { expr } else { exprs.next() };
                S::Node(self.cols.nodes(
                    &mut self.map,
                    HirNode {
                        tag,
                        handle,
                        actuals: presence(c, K::Actuals),
                        body: presence(c, K::NodeBody),
                        children,
                    },
                    span,
                )?)
            }
            // Recovery must not turn obsolete operators into valid ports or writes.
            K::Param if has(c, K::Bang) => S::Error,
            K::Provide if has(c, K::ColonEq) => S::Error,
            K::Binding if has(c, K::ColonEq) => S::Expr(self.expr(E::Error, span)?),
            K::Binding if binding == BindOp::Value => S::Expr(expr.ok_or(ArenaError)?),
            K::Binding => return Ok(V::Binding(binding, self.block(c)?)),
            K::Property | K::Actual | K::ContextEntry => {
                let a = if let Some((op, b)) = c.iter().find_map(|x| {
                    if let V::Binding(op, b) = x.v {
                        Some((op, b))
                    } else {
                        None
                    }
                }) {
                    HirAttr::Binding(first.ok_or(ArenaError)?, op, b)
                } else {
                    HirAttr::Property(first, expr.ok_or(ArenaError)?)
                };
                S::Attr(self.cols.attrs(&mut self.map, a, span)?)
            }
            K::RootSpread => {
                self.map.anchor(Anchor::Spread, span);
                S::Attr(self.cols.attrs(
                    &mut self.map,
                    HirAttr::Spread(caps.map_or(SpreadCaps::Whole, SpreadCaps::Explicit)),
                    span,
                )?)
            }
            K::Param | K::SkinParam | K::FnParam => {
                let state_initializer = if word(c, "inout") && !has(c, K::Question) {
                    expr.and_then(|e| self.state_initializer(e))
                } else {
                    None
                };
                let inout_kind = word(c, "inout").then(|| {
                    if has(c, K::Question) {
                        InoutKind::Relay
                    } else if state_initializer.is_some() {
                        InoutKind::LocalState
                    } else {
                        // Keep an invalid default on the required port for E414.
                        InoutKind::Controlled
                    }
                });
                let inout = match inout_kind {
                    Some(InoutKind::Controlled) => Some(InoutMode::Required),
                    Some(InoutKind::Relay) => Some(InoutMode::PureRelay),
                    Some(InoutKind::LocalState) => expr.map(InoutMode::LocalState),
                    None => None,
                };
                let suffixes = self.sequence(
                    c.iter()
                        .filter(|x| x.k == K::DeclSuffix)
                        .filter_map(Child::located),
                )?;
                S::Param(self.cols.params(
                    &mut self.map,
                    HirParam {
                        name: first.ok_or(ArenaError)?,
                        ty,
                        default: expr,
                        inout,
                        inout_kind,
                        state_initializer,
                        caps,
                        suffixes,
                    },
                    span,
                )?)
            }
            K::PartSpec | K::ExportPart | K::ExportOn | K::ExportSlot => {
                let suffixes = self.sequence(
                    c.iter()
                        .filter(|x| x.k == K::DeclSuffix)
                        .filter_map(Child::located),
                )?;
                if k == K::PartSpec {
                    S::Part(self.cols.parts(
                        &mut self.map,
                        VisualPart {
                            name: first.ok_or(ArenaError)?,
                            inner: second,
                            exported: word(c, "export"),
                            caps,
                            suffixes,
                        },
                        span,
                    )?)
                } else {
                    S::Forward(self.cols.forwards(
                        &mut self.map,
                        Forward {
                            kind: forward_kind(k),
                            inner: if has(c, K::Eq) { second } else { first },
                            effective_outer: first,
                            explicit_outer: first.is_some(),
                            has_binder_list: false,
                            caps,
                            payload: suffixes,
                        },
                        span,
                    )?)
                }
            }
            K::ExportPartGroup | K::ExportOnGroup | K::ExportSlotGroup => {
                S::Control(C::ExportGroup(forward_kind(k)), self.block(c)?)
            }
            K::SlotDelegation => {
                self.map.anchor(Anchor::SlotDelegation, span);
                return Ok(V::Delegate(first, self.block(c)?));
            }
            K::FillSlot => {
                if let Some((outer, payload)) = c.iter().find_map(|x| {
                    if let V::Delegate(o, p) = x.v {
                        Some((o, p))
                    } else {
                        None
                    }
                }) {
                    let payload = self.sequence(
                        c.iter()
                            .filter(|x| x.k == K::FillArg)
                            .filter_map(Child::located)
                            .chain([(
                                S::Control(C::Scope, payload),
                                c.iter()
                                    .find(|x| x.k == K::SlotDelegation)
                                    .ok_or(ArenaError)?
                                    .span,
                            )]),
                    )?;
                    S::Forward(self.cols.forwards(
                        &mut self.map,
                        Forward {
                            kind: ForwardKind::Slot,
                            inner: first,
                            effective_outer: outer,
                            explicit_outer: outer.is_some(),
                            has_binder_list: parens,
                            caps: None,
                            payload,
                        },
                        span,
                    )?)
                } else {
                    S::Control(C::Fill(parens), self.block(c)?)
                }
            }
            K::Slot => {
                let contract = self.block(c)?;
                S::Slot(self.cols.slots(
                    &mut self.map,
                    Slot {
                        name: first,
                        has_argument_list: has(c, K::SlotArgs),
                        has_fallback: has(c, K::Body),
                        contract,
                    },
                    span,
                )?)
            }
            K::WrapsClause => {
                let path = expr.ok_or(ArenaError)?;
                S::Wraps(path, self.wire_role(path))
            }
            K::StateScope => S::StateScope(first.ok_or(ArenaError)?),
            K::SkinMatch => {
                let input = expr.ok_or(ArenaError)?;
                let arms = self.sequence(
                    c.iter()
                        .filter(|x| x.k == K::NodeArm)
                        .filter_map(Child::located),
                )?;
                S::SkinMatch(self.cols.skin_matches(
                    &mut self.map,
                    SkinMatch { input, arms },
                    span,
                )?)
            }
            K::WhenBlock | K::WhenElse => {
                let effects = self.sequence(
                    c.iter()
                        .filter(|x| x.expr().is_none())
                        .filter_map(Child::located),
                )?;
                if k == K::WhenElse {
                    return Ok(V::Branch(WhenElse {
                        condition: expr,
                        effects,
                    }));
                }
                let start = self.cols.branches.len();
                for x in c {
                    if let V::Branch(branch) = x.v {
                        self.cols.branches(&mut self.map, branch, x.span)?;
                    }
                }
                let branches = Slice::new(
                    self.cols.local::<WhenElse>(start),
                    self.cols.branches.len() - start,
                )?;
                S::Rule(self.cols.rules(
                    &mut self.map,
                    RuleArm {
                        branches,
                        condition: expr.ok_or(ArenaError)?,
                        effects,
                    },
                    span,
                )?)
            }
            K::SkinBody => {
                let effects = self.block(c)?;
                S::Skin(self.cols.skins(&mut self.map, HirSkin { effects }, span)?)
            }
            K::ValueArm => S::ValueArm(self.block(c)?),
            K::Case | K::Pattern | K::LetPattern | K::DotCase | K::TuplePattern | K::PatArg => {
                let p = match k {
                    K::Pattern if !has(c, K::Pipe) => {
                        return Ok(V::Stmt(S::Pattern(pattern(c).ok_or(ArenaError)?)));
                    }
                    K::Pattern => HirPattern::Alternative(self.block(c)?),
                    K::TuplePattern => HirPattern::Tuple(self.block(c)?),
                    K::LetPattern if parens => HirPattern::Tuple(self.block(c)?),
                    K::PatArg if has(c, K::Ellipsis) => HirPattern::Rest,
                    K::PatArg if first.is_some() => {
                        HirPattern::Named(first.ok_or(ArenaError)?, pattern(c).ok_or(ArenaError)?)
                    }
                    K::DotCase => {
                        let name = self.intern(
                            c.iter()
                                .find(|x| x.k == K::Ident)
                                .and_then(Child::token)
                                .unwrap_or_default(),
                        )?;
                        let id = self.expr(
                            E::DotMember {
                                name,
                                has_argument_list: parens,
                                args: Slice::default(),
                            },
                            span,
                        )?;
                        HirPattern::Variant(id, self.block(c)?, parens)
                    }
                    _ if expr.is_some() => HirPattern::Variant(
                        expr.ok_or(ArenaError)?,
                        self.sequence(
                            c.iter()
                                .filter(|x| x.k == K::PatArg)
                                .filter_map(Child::located),
                        )?,
                        parens,
                    ),
                    _ if first.is_some() => HirPattern::Bind(first.ok_or(ArenaError)?),
                    _ if pattern(c).is_some() => {
                        return Ok(V::Stmt(S::Pattern(pattern(c).ok_or(ArenaError)?)));
                    }
                    _ => self.literal(c)?.map_or(HirPattern::Error, |l| {
                        HirPattern::Literal(l, has(c, K::Minus))
                    }),
                };
                S::Pattern(self.cols.patterns(&mut self.map, p, span)?)
            }
            K::PureBlock => {
                let block = self.block(c)?;
                S::Expr(self.expr(E::Block(block), span)?)
            }
            K::PlaceField | K::TrackField | K::Frame | K::EdgeState | K::MaxDepth => {
                let modifier = c
                    .iter()
                    .find(|x| {
                        matches!(x.k, K::Ident | K::NumCandidate)
                            && !(k == K::MaxDepth && x.k == K::Ident)
                    })
                    .and_then(Child::token)
                    .map(|t| self.intern(t))
                    .transpose()?;
                let fields = self.sequence(
                    modifier
                        .map(|s| (S::Modifier(s), span))
                        .into_iter()
                        .chain(c.iter().filter_map(Child::located)),
                )?;
                match k {
                    K::Frame => S::Motion(M::Frame, fields),
                    K::TrackField => S::Motion(M::TrackField, fields),
                    K::EdgeState => S::Motion(M::State, fields),
                    K::MaxDepth => S::Declare(D::MaxDepth, fields),
                    _ => S::Control(C::Field, fields),
                }
            }
            K::SkinSpread | K::EmitOp | K::MotionCue => {
                let args = self.args_only(c)?;
                let fields = self.sequence(
                    c.iter().filter_map(Child::located).chain(
                        (args.start()..args.start() + args.len())
                            .filter_map(Handle::new)
                            .map(|id| (S::Argument(id), span)),
                    ),
                )?;
                match k {
                    K::SkinSpread => S::Control(C::Spread(parens), fields),
                    K::EmitOp => S::Control(
                        if has(c, K::ChannelTarget) {
                            C::WriteIntent
                        } else {
                            C::Emit
                        },
                        fields,
                    ),
                    _ => S::Motion(M::Cue, fields),
                }
            }
            K::CompParams | K::FnParams => S::Declare(D::Parameter, self.block(c)?),
            K::ComponentBody
            | K::Body
            | K::SkinLeafBody
            | K::ModBody
            | K::ModPartBody
            | K::IfCond => S::Control(C::Scope, self.block(c)?),
            K::SlotArgs | K::SlotHeadArg => {
                S::Control(C::Payload(k == K::SlotArgs), self.block(c)?)
            }
            K::FillArg | K::BindField => S::Control(
                C::Bind(word(c, "true") || has(c, K::Ellipsis)),
                self.block(c)?,
            ),
            K::EnumCase => S::Declare(D::EnumCase, self.block(c)?),
            K::Field | K::PayloadField => S::Declare(D::Field, self.block(c)?),
            K::PayloadDecl => S::Declare(D::Payload, self.block(c)?),
            K::TokenField => S::Declare(D::Token, self.block(c)?),
            K::ThemeField => S::Declare(D::Theme, self.block(c)?),
            K::TokenGroup | K::ThemeGroup => S::Declare(D::Group, self.block(c)?),
            K::Event => S::Declare(D::Event, self.block(c)?),
            K::Out => S::Declare(D::Output, self.block(c)?),
            K::Let => S::Declare(D::Let, self.block(c)?),
            K::State => S::Declare(D::State, self.block(c)?),
            K::Computed => S::Declare(D::Computed, self.block(c)?),
            K::Extern => S::Declare(D::Extern, self.declaration_fields(k, c)?),
            K::Action => S::Declare(D::Action, self.declaration_fields(k, c)?),
            K::Choreo
            | K::Edge
            | K::EdgeStates
            | K::Handoff
            | K::MotionTarget
            | K::Track
            | K::TrackOffset => S::Motion(
                match k {
                    K::Choreo => M::Choreography,
                    K::Edge => M::Transition,
                    K::EdgeStates => M::States,
                    K::Handoff => M::Handoff,
                    K::MotionTarget => M::Target,
                    K::Track if word(c, "play") => M::Play,
                    K::Track => M::Tween,
                    _ => M::Offset,
                },
                self.block(c)?,
            ),
            K::IfNode | K::IfHandler => S::Control(C::If, self.block(c)?),
            K::ElseNode | K::ElseHandler => S::Control(C::Else, self.block(c)?),
            K::MatchNode | K::MatchHandler => S::Control(C::Match, self.block(c)?),
            K::NodeArm | K::HandlerArm => S::Control(C::Arm, self.block(c)?),
            K::IfLet => S::Control(C::IfLet, self.block(c)?),
            K::ForNode => S::Control(C::For, self.block(c)?),
            K::ForSource => S::Control(C::Source, self.block(c)?),
            K::Provide => S::Control(C::Provide(binding), self.block(c)?),
            K::Consume => S::Control(C::Consume(word(c, "inout")), self.block(c)?),
            K::On => S::Control(C::On(parens), self.block(c)?),
            K::Handler => S::Control(C::Handler, self.block(c)?),
            K::SetOp => S::Control(C::Set, self.block(c)?),
            K::Writable => S::Control(C::Place, self.block(c)?),
            K::PlaceIndex => S::Control(C::Index, self.block(c)?),
            K::ChannelTarget => S::Control(C::Targets, self.block(c)?),
            K::Policy => S::Control(C::Policy, self.block(c)?),
            K::CommandContext => S::Control(C::CommandContext, self.block(c)?),
            K::ContextMask => S::Control(C::Mask, self.block(c)?),
            K::OverridePart => S::Control(C::Override, self.block(c)?),
            K::PartSkin | K::ModPart => S::Control(C::Part, self.block(c)?),
            K::Bom
            | K::Whitespace
            | K::Newline
            | K::BareCr
            | K::LineComment
            | K::DocComment
            | K::BlockComment
            | K::Ident
            | K::NumCandidate
            | K::Color
            | K::String
            | K::Raw
            | K::FmtOpen
            | K::FmtText
            | K::FmtEscape
            | K::InterpOpen
            | K::FmtColon
            | K::FmtPrecision
            | K::InterpClose
            | K::FmtClose
            | K::LParen
            | K::RParen
            | K::LBracket
            | K::RBracket
            | K::LBrace
            | K::RBrace
            | K::Comma
            | K::Semicolon
            | K::Dot
            | K::DotDot
            | K::ColonColon
            | K::At
            | K::Amp
            | K::Dollar
            | K::Ellipsis
            | K::BindForward
            | K::Bind
            | K::Arrow
            | K::ThinArrow
            | K::Colon
            | K::ColonEq
            | K::Eq
            | K::Question
            | K::QuestionDot
            | K::Coalesce
            | K::Or
            | K::Pipe
            | K::And
            | K::Bang
            | K::EqEq
            | K::NotEq
            | K::Lt
            | K::Le
            | K::Gt
            | K::Ge
            | K::GtGt
            | K::GtGtEq
            | K::Plus
            | K::Minus
            | K::Star
            | K::Slash
            | K::Percent
            | K::Missing
            | K::ErrorToken
            | K::Eof
            | K::Module
            | K::FretHeader
            | K::TokenTree
            | K::TokenTreeGroup
            | K::FormatTree
            | K::Fragment
            | K::Import
            | K::Reexport
            | K::Enum
            | K::Struct
            | K::TypeAlias
            | K::ConstDecl
            | K::ContextDecl
            | K::FnDecl
            | K::Tokens
            | K::Theme
            | K::PureAlias
            | K::Skin
            | K::ModOverride
            | K::Keyframes
            | K::Keymap
            | K::Component
            | K::Ref
            | K::VariantName
            | K::Query
            | K::TokenPath
            | K::FmtString
            | K::BinaryExpr
            | K::PrefixExpr
            | K::PostfixField
            | K::PostfixIndex
            | K::CallExpr
            | K::ListExpr
            | K::RecordExpr
            | K::MatchExpr
            | K::TernaryExpr
            | K::ParenExpr
            | K::TupleExpr
            | K::LiteralExpr
            | K::NameExpr
            | K::DotEnum
            | K::Selector
            | K::SelectorName
            | K::ClassSelector
            | K::StateSelector
            | K::PartTail
            | K::Attribute
            | K::PredFn
            | K::FlatSelector
            | K::BusDecl => return Err(ArenaError),
        };
        Ok(V::Stmt(s))
    }
    fn args_only(&mut self, c: &[Child]) -> Result<Slice<HirArg>, ArenaError> {
        let start = self.cols.args.len();
        for x in c {
            if let Value::Arg(a) = x.v {
                self.map.anchor(Anchor::Argument, x.span);
                self.cols.args.push(a);
            }
        }
        Slice::new(
            self.cols.local::<HirArg>(start),
            self.cols.args.len() - start,
        )
    }
}
fn forward_kind(k: K) -> ForwardKind {
    match k {
        K::ExportSlot | K::ExportSlotGroup => ForwardKind::Slot,
        K::ExportOn | K::ExportOnGroup => ForwardKind::Event,
        _ => ForwardKind::Part,
    }
}
fn pattern(c: &[Child]) -> Option<Handle<HirPattern>> {
    c.iter().find_map(|x| {
        if let S::Pattern(p) = x.stmt()? {
            Some(p)
        } else {
            None
        }
    })
}
fn candidate(text: &str) -> Option<TermCandidate> {
    use TermCandidate::*;
    Some(match text {
        "hover" | "pressed" | "focused" | "focus_visible" | "disabled" | "readonly" | "rtl"
        | "selected" | "checked" | "indeterminate" | "open" | "active" | "dragging"
        | "drop_target" | "invalid" => State,
        "high_contrast" | "reduced_motion" => Preference,
        "transparent" | "inherit" => Color,
        "concentric" | "parent_radius" => FutureRadius,
        "first_item" | "last_item" => FutureState,
        _ => return None,
    })
}
fn binary(k: K) -> Option<BinaryOp> {
    use BinaryOp::*;
    Some(match k {
        K::Plus => Add,
        K::Minus => Subtract,
        K::Star => Multiply,
        K::Slash => Divide,
        K::Percent => Remainder,
        K::EqEq => Equal,
        K::NotEq => NotEqual,
        K::Lt => Less,
        K::Le => LessEqual,
        K::Gt => Greater,
        K::Ge => GreaterEqual,
        K::And => And,
        K::Or => Or,
        K::Coalesce => Coalesce,
        _ => return None,
    })
}

// The parser has already validated the strings. Avoid allocating for the common
// unescaped spelling while leaving raw and escaped forms to the shared decoder.
fn decode(text: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !text.contains('\\')
        && let Some(body) = text.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
    {
        return Some(body.into());
    }
    fret_syntax::decode_string_literal(text).map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::K;
    use crate::model::tokens::frozen_token_tag;

    #[test]
    fn frozen_lexical_tags_match_v1_identity_format() {
        let lexical = [
            K::Bom,
            K::Whitespace,
            K::Newline,
            K::BareCr,
            K::LineComment,
            K::DocComment,
            K::BlockComment,
            K::Ident,
            K::NumCandidate,
            K::Color,
            K::String,
            K::Raw,
            K::FmtOpen,
            K::FmtText,
            K::FmtEscape,
            K::InterpOpen,
            K::FmtColon,
            K::FmtPrecision,
            K::InterpClose,
            K::FmtClose,
            K::LParen,
            K::RParen,
            K::LBracket,
            K::RBracket,
            K::LBrace,
            K::RBrace,
            K::Comma,
            K::Semicolon,
            K::Dot,
            K::DotDot,
            K::ColonColon,
            K::At,
            K::Amp,
            K::Dollar,
            K::Ellipsis,
            K::BindForward,
            K::Bind,
            K::Arrow,
            K::ThinArrow,
            K::Colon,
            K::ColonEq,
            K::Eq,
            K::Question,
            K::QuestionDot,
            K::Coalesce,
            K::Or,
            K::Pipe,
            K::And,
            K::Bang,
            K::EqEq,
            K::NotEq,
            K::Lt,
            K::Le,
            K::Gt,
            K::Ge,
            K::GtGt,
            K::GtGtEq,
            K::Plus,
            K::Minus,
            K::Star,
            K::Slash,
            K::Percent,
            K::Missing,
            K::ErrorToken,
            K::Eof,
        ];
        for (tag, kind) in (0..).zip(lexical) {
            assert_eq!(frozen_token_tag!(kind, K), tag, "{kind:?}");
        }
        assert_eq!(frozen_token_tag!(K::Module, K), u16::MAX);
        assert_eq!(frozen_token_tag!(K::Choreo, K), u16::MAX);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod adr0029 {
    use super::*;
    use fret_syntax::{
        ast::{self, AstNode},
        parse,
    };

    #[test]
    fn ownership_agrees_with_ast_including_recovered_relay_defaults() {
        let parsed = parse("@fret(1)
component P(inout x: Bool, inout? y: Bool?, inout? bad: Int = state(0), inout z: Int = state(/*init*/ inc(2)), inout old: Bool? = null, inout required: Bool, inout: Bool, ordinary: Int = state(1), inout other: Int = pkg::state(1), inout pair: Int = state(1, 2), inout named: Int = state(x: 1)) {}");
        assert_eq!(parsed.diagnostics().len(), 1);
        let lowered = lower(parsed.cursor()).unwrap();
        lowered.validate().unwrap();
        let (id, _) = lowered.items.items().iter().next().unwrap();
        let body = lowered.hir.body(id).unwrap();
        let params = parsed
            .root()
            .descendants()
            .filter_map(ast::Param::cast)
            .collect::<Vec<_>>();
        assert_eq!(body.params().len(), params.len());
        for (hir, ast) in body.params().values().iter().zip(params) {
            assert_eq!(
                hir.inout_kind,
                ast.inout_kind().map(|kind| match kind {
                    ast::InoutKind::Controlled | ast::InoutKind::RawDefault =>
                        InoutKind::Controlled,
                    ast::InoutKind::Relay => InoutKind::Relay,
                    ast::InoutKind::LocalState => InoutKind::LocalState,
                })
            );
            for (expr, source) in [
                (hir.default, ast.default_value()),
                (hir.state_initializer, ast.state_initializer()),
            ] {
                assert_eq!(
                    expr.and_then(|e| lowered.source_map.range(id, e)),
                    source.map(|e| e.syntax().range())
                );
            }
        }
    }

    #[test]
    fn typed_rules_forwarding_scopes_and_nested_patch_ranges() {
        let rules = "match (tone, active) { (.Soft, true) | (.Strong, _) => { radius_start: .concentric }, _ => { radius: .parent_radius } }
        when .first_item { bg: .inherit } else when .last_item { match tone { _ => { bg: .transparent } } } else { when .focused { opacity: 1 } }";
        let source = format!(
            r#"@fret(1)
component Card(...root: Props<Control>) wraps headless::Tabs::Trigger {{
 row &card(...root<Layout - pad - gap, Paint, Motion>) state_scope panel @item_group @wire(headless::Tabs::Panel)
 @theme(apply: light, patch: {{ $pkg::Ui.bg: .transparent, ink: .inherit, nested {{ fg: #fff, "2xl" {{ size: 4dp + 2dp }} }}, $Ui.scale["2xl"]: {{ ...$Ui.text.body, size: 16rem }} }}) {{
 state_scope group;
 export slot @deprecated(note: "old")
 export slot {{ title, caption = label }}
 export on {{ press, change = updated }}
 when &card.hover || scope::Card.focused || model.hover || other::Card.hover || &card?.hover {{ {rules} }}
 }}
}}
skin A {{ {rules} part label {{ {rules} }} }}
@mod override A {{ part label {{ {rules} }} }}"#
        );
        let parsed = parse(&source);
        assert!(parsed.is_ok(), "{:?}", parsed.diagnostics());
        let lowered = lower(parsed.cursor()).unwrap();
        lowered.validate().unwrap();
        let (id, _) = lowered.items.items().iter().next().unwrap();
        let body = lowered.hir.body(id).unwrap();
        let caps = body.caps().values();
        assert_eq!(
            caps[1]
                .exclusions
                .get(body.names())
                .unwrap()
                .iter()
                .map(|s| body.text(*s).unwrap())
                .collect::<Vec<_>>(),
            ["pad", "gap"]
        );
        assert!(caps[2].exclusions.is_empty());
        let slots = body.forwards().values();
        assert_eq!(slots.len(), 5);
        assert!(
            slots[0].inner.is_none()
                && matches!(body.block(slots[0].payload), Some([S::Suffix(_)]))
        );
        assert_eq!(
            body.text(slots[2].effective_outer.unwrap()),
            Some("caption")
        );
        assert_eq!(body.text(slots[2].inner.unwrap()), Some("label"));
        assert_eq!(body.text(slots[4].inner.unwrap()), Some("updated"));
        assert_eq!(
            body.stmts()
                .iter()
                .filter(|s| matches!(s, S::StateScope(_)))
                .count(),
            2
        );
        let fields = body
            .exprs()
            .iter()
            .filter_map(|(i, _)| body.state_receiver(i))
            .collect::<Vec<_>>();
        assert!(
            matches!(&fields[..],[StateReceiver::Handle(h), StateReceiver::Scope(s)] if body.text(*h)==Some("card") && body.text(*s)==Some("Card"))
        );
        let attachments = body.attachments().values();
        assert_eq!(
            attachments[0].kind,
            AttachmentKind::Directive(BuiltinDirective::ItemGroup)
        );
        assert_eq!(
            attachments[1].wire.unwrap(),
            WireRole::lookup("Tabs", "Panel").unwrap()
        );
        assert!(matches!(attachments[2].kind, AttachmentKind::ThemeApply(_)));
        let patch = body.patches().get(attachments[2].patch.unwrap()).unwrap();
        let entries = patch.entries.get(body.patch_entries().values()).unwrap();
        assert_eq!(entries.len(), 4);
        assert!(entries[0].has_dollar && !entries[1].has_dollar);
        assert!(matches!(
            body.exprs().get(entries[0].path),
            Some(E::TokenRef(_, 1))
        ));
        assert!(matches!(entries[2].value, ThemePatchValue::Group(_)));
        assert_eq!(body.patch_entries().len(), 7);
        for (i, entry) in body.patch_entries().iter() {
            let span = lowered.source_map.range(id, i).unwrap();
            if let ThemePatchValue::Expr(e) = entry.value {
                let rhs = lowered.source_map.range(id, e).unwrap();
                assert!(span.start < rhs.start && span.end == rhs.end);
            }
        }
        for (body, count) in lowered.hir.bodies().iter().zip([1, 2, 1]) {
            let body = body.as_ref();
            assert_eq!(
                body.stmts()
                    .iter()
                    .filter(|s| matches!(s, S::SkinMatch(_)))
                    .count(),
                2 * count
            );
            assert_eq!(body.branches().len(), 2 * count);
            assert!(body.branches().values()[0].condition.is_some());
            assert!(body.branches().values()[1].condition.is_none());
            assert!(
                body.patterns()
                    .values()
                    .iter()
                    .any(|p| matches!(p, HirPattern::Tuple(_)))
            );
        }
    }
}
