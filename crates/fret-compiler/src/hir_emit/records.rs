//! Template records, binding storage and worklist dispatch for HIR owners and blocks.

use super::*;
use crate::model::nodes::Controller;
use crate::model::resources::{mod_composite_property, mod_property_cost};

mod control_flow;
mod directives;
mod encoding;
mod events;
mod motion;
mod nodes;
mod owners;
mod slots;
mod style;

// Only the active owner borrows the image and resolver. Calls suspend the
// remaining owner-local state until their records or value have been emitted.
pub(super) struct SuspendedOwner<'a> {
    id: u16,
    origin: OwnerId,
    kind: DagOwnerKind,
    body: &'a BodyHir,
    locals: BTreeMap<String, Expr>,
    bindings: Vec<Binding>,
    guards: Vec<u32>,
    params: Vec<(u16, u16)>,
    records: Vec<records::Record>,
    style: guards::StyleScope,
    depth: u16,
    pruned_ifs: HashMap<Block, bool>,
}
impl<'a> Owner<'a, '_> {
    pub(super) fn enter_owner(&mut self, origin: OwnerId, body: &'a BodyHir) -> SuspendedOwner<'a> {
        SuspendedOwner {
            id: self.id,
            origin: std::mem::replace(&mut self.origin, origin),
            kind: self.kind,
            body: std::mem::replace(&mut self.body, body),
            locals: std::mem::take(&mut self.locals),
            bindings: std::mem::take(&mut self.bindings),
            guards: std::mem::take(&mut self.guards),
            params: std::mem::take(&mut self.params),
            records: std::mem::take(&mut self.records),
            style: std::mem::take(&mut self.style),
            depth: std::mem::take(&mut self.depth),
            pruned_ifs: std::mem::take(&mut self.pruned_ifs),
        }
    }
    pub(super) fn resume_owner(&mut self, saved: SuspendedOwner<'a>) {
        self.id = saved.id;
        self.origin = saved.origin;
        self.kind = saved.kind;
        self.body = saved.body;
        self.locals = saved.locals;
        self.bindings = saved.bindings;
        self.guards = saved.guards;
        self.params = saved.params;
        self.records = saved.records;
        self.style = saved.style;
        self.depth = saved.depth;
        self.pruned_ifs = saved.pruned_ifs;
    }
}

pub(super) struct Record {
    pub(super) tag: Tag,
    pub(super) name: Option<String>,
    pub(super) handle: Option<String>,
    pub(super) source_node: Option<NodeId>,
    correspondence: Option<[u8; 32]>,
    entries: Vec<String>,
    symbols: Vec<(usize, String)>,
    type_patches: Vec<(usize, u16)>,
    output_patches: Vec<(usize, String, String)>,
    pub(super) attachment: Option<attachments::Leaf>,
    pub(super) flags: u16,
    pub(super) size: u32,
    refs: Vec<u32>,
    pub(super) payload: Vec<u32>,
}

fn portal(b: &BodyHir, st: HirStmt) -> Option<Handle<Attachment>> {
    let HirStmt::Attach(id) = st else { return None };
    matches!(
        b.attachments().get(id)?.kind,
        AttachmentKind::Directive(fret_syntax::BuiltinDirective::Portal)
    )
    .then_some(id)
}

#[derive(Clone, Copy)]
struct NodeSite {
    root: bool,
    callee_rank: Option<usize>,
}

type NodeContext<'a> = (
    &'a str,
    &'a mut BTreeMap<String, u32>,
    Option<Block>,
    NodeSite,
);
struct NodeFields {
    name: String,
    values: BTreeMap<String, u32>,
    children: Option<Block>,
    site: NodeSite,
}
enum RecordJob<'d> {
    Build(&'d str, &'d [String], bool),
    Block(Block, Tag, Option<Box<NodeFields>>),
    Conditional(Block),
    Spread(Block),
}
type RecordFrame<'s, 'c, 'a, 'u, 'd> = crate::hir::worklist::Frame<
    's,
    'c,
    Owner<'a, 'u>,
    RecordJob<'d>,
    Result<BTreeMap<String, u32>>,
>;
impl Owner<'_, '_> {
    pub(super) fn build(&mut self, name: &str, entries: &[String], public: bool) -> Result<()> {
        self.emit_records(RecordJob::Build(name, entries, public))
    }
    fn emit_records(&mut self, root: RecordJob<'_>) -> Result<()> {
        crate::hir::worklist::run(self, root, async |mut frame, job| {
            match job {
                RecordJob::Build(name, entries, public) => {
                    frame.emit_owner(name, entries, public).await?
                }
                RecordJob::Spread(block) => {
                    let body = frame.body;
                    for &stmt in body.block(block).ok_or(INVALID)? {
                        if frame.kind == DagOwnerKind::AppSkin
                            || !matches!(stmt, HirStmt::Control(Control::Part, _))
                        {
                            frame
                                .block_stmt(
                                    stmt,
                                    Tag::SkinLeafBody,
                                    &mut None,
                                    false,
                                    &mut Vec::new(),
                                )
                                .await?;
                        }
                    }
                }
                RecordJob::Conditional(block) => frame.conditional(block).await?,
                RecordJob::Block(block, tag, mut fields) => {
                    let context = fields
                        .as_mut()
                        .map(|f| (f.name.as_str(), &mut f.values, f.children, f.site));
                    frame.emit_block(block, tag, context).await?;
                    if let Some(f) = fields {
                        return Ok(f.values);
                    }
                }
            }
            Ok(BTreeMap::new())
        })
        .map(drop)
    }
}

impl Image {
    // Handlers and forwarded events belong to the call site. The callee may
    // have been emitted earlier, or another specialization may be active.
    fn call_event(&self, owner: OwnerId, rank: Option<usize>, event: &str) -> Option<&Payload> {
        rank.and_then(|r| self.projections.get(&r)?.events.get(event))
            .or_else(|| self.events.get(&(owner, event.to_owned())))
    }
}

type DelayedHandler = (usize, Block, BTreeMap<String, Expr>, usize);

impl Owner<'_, '_> {
    fn rec(&self, idx: usize) -> Result<&Record> {
        self.records.get(idx).ok_or(INVALID)
    }

    pub(super) fn rec_mut(&mut self, idx: usize) -> Result<&mut Record> {
        self.records.get_mut(idx).ok_or(INVALID)
    }

    pub(super) fn start(&mut self, tag: Tag, name: Option<&str>) -> usize {
        let idx = self.records.len();
        self.records.push(Record {
            tag,
            name: name.map(str::to_owned),
            handle: None,
            source_node: None,
            correspondence: None,
            entries: Vec::new(),
            symbols: Vec::new(),
            type_patches: Vec::new(),
            output_patches: Vec::new(),
            attachment: None,
            flags: 0,
            size: 1,
            refs: Vec::new(),
            payload: Vec::new(),
        });
        idx
    }

    pub(super) fn end(&mut self, idx: usize) -> Result<()> {
        let size = count(self.records.len().checked_sub(idx).ok_or(INVALID)?)?;
        self.rec_mut(idx)?.size = size;
        Ok(())
    }

    fn bind_ex(
        &mut self,
        idx: usize,
        name: &str,
        mut value: Expr,
        slot: Option<u16>,
        style_prop: Option<String>,
    ) -> Result<u32> {
        let is_mod = matches!(self.kind, DagOwnerKind::ModOverride | DagOwnerKind::ModSkin);
        if is_mod {
            let folded = crate::model::tokens::fold(value.clone());
            let profile = self.image.profile;
            let normalized =
                if name == "box_shadow" && self.image.types.list_elem(folded.ty).is_some() {
                    self.image
                        .types
                        .mod_shadow_list(&profile, folded)
                        .map(|(record, extra)| {
                            self.image.mod_extra_offscreen =
                                self.image.mod_extra_offscreen.saturating_add(extra);
                            record
                        })
                } else {
                    mod_property_cost(&self.image.types, &profile, name, &folded).map(|_| folded)
                };
            let Some(folded) = normalized else {
                let u = self.resolver.universe;
                self.image.diagnostic = Some(CompilerDiagnostic::error(
                    "E613",
                    u.path(self.origin.file),
                    u.snapshot(self.origin.file)
                        .and_then(|snap| sema::owner_span(snap, self.origin)),
                    format!("`{name}` exceeds the Mod property bounds"),
                ));
                return Err(LoadError::ModPolicyOrBoundsViolation);
            };
            if mod_composite_property(name) {
                let (offscreen, radius) =
                    mod_property_cost(&self.image.types, &profile, name, &folded)
                        .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
                self.image.mod_composite_offscreen = self
                    .image
                    .mod_composite_offscreen
                    .checked_add(offscreen)
                    .ok_or(CAP)?;
                self.image.mod_max_blur = self.image.mod_max_blur.max(radius);
                value = folded;
            }
        }
        if self.image.max_depths.contains_key(&self.origin) {
            value = crate::model::tokens::fold(value);
        }
        let dag = count(self.image.dags.len())?;
        let pkg = self
            .resolver
            .universe
            .scope(self.origin.file)
            .ok_or(INVALID)?
            .package;
        self.image.dags.push(Dag {
            owner: self.kind,
            owner_id: self.id,
            root: value,
        });
        self.image.binding_meta.push(BindingMeta {
            dag,
            style_prop,
            pkg,
        });
        let binding_idx = count(self.bindings.len())?;
        self.rec_mut(idx)?.refs.push(binding_idx);
        self.bindings.push(Binding {
            name: name.into(),
            dag,
            slot: slot.unwrap_or(u16::MAX),
        });
        Ok(dag)
    }

    pub(super) fn bind(
        &mut self,
        idx: usize,
        name: &str,
        value: Expr,
        slot: Option<u16>,
    ) -> Result<u32> {
        self.bind_ex(idx, name, value, slot, None)
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn block(&mut self, block: Block, tag: Tag, node: Option<NodeContext<'_>>) -> Result<()> {
        if let Some((name, values, children, site)) = node {
            let context = NodeFields {
                name: name.to_owned(),
                values: std::mem::take(values),
                children,
                site,
            };
            *values = self
                .child(RecordJob::Block(block, tag, Some(Box::new(context))))
                .await?;
        } else {
            self.child(RecordJob::Block(block, tag, None)).await?;
        }
        Ok(())
    }

    async fn emit_block(
        &mut self,
        block: Block,
        tag: Tag,
        mut node: Option<NodeContext<'_>>,
    ) -> Result<()> {
        let let_mark = self.style.lets.len();
        let parent_locals = matches!(
            tag,
            Tag::Body | Tag::NodeBody | Tag::Handler | Tag::WhenBlock | Tag::SkinLeafBody
        )
        .then(|| self.locals.clone());
        let idx = if tag == Tag::WhenBlock {
            self.records.len().checked_sub(1).ok_or(INVALID)?
        } else {
            self.start(tag, None)
        };
        let b = self.body;
        if tag == Tag::ComponentBody {
            self.export_events()?;
        }
        let mut delayed = Vec::new();
        let native = node.as_ref().is_some_and(|(tag, _, _, _)| {
            Controller::for_node_tag(tag).is_some()
                || self
                    .body
                    .stmts()
                    .iter()
                    .any(|s| matches!(s, HirStmt::Wraps(..)))
                    && self
                        .resolver
                        .universe
                        .resolve(self.origin.file, tag)
                        .is_none()
        });
        for &st in b.block(block).ok_or(INVALID)? {
            if tag == Tag::NodeBody && portal(b, st).is_some() {
                continue;
            }
            self.block_stmt(st, tag, &mut node, native, &mut delayed)
                .await?;
        }
        if !delayed.is_empty() {
            self.delayed_handlers(delayed, &node).await?;
        }
        self.style.lets.truncate(let_mark);
        if let Some(locals) = parent_locals {
            self.locals = locals;
        }
        self.end(idx)
    }

    async fn block_stmt(
        &mut self,
        st: HirStmt,
        tag: Tag,
        node: &mut Option<NodeContext<'_>>,
        native: bool,
        delayed: &mut Vec<DelayedHandler>,
    ) -> Result<()> {
        let b = self.body;
        match st {
            HirStmt::Attach(a) => self.directive(a),
            HirStmt::Motion(Motion::Choreography, fields) => self.choreography(fields),
            HirStmt::Modifier(_) if tag == Tag::Frame => Ok(()),
            HirStmt::Control(Control::Scope, scope) if tag == Tag::Frame => {
                self.block(scope, Tag::SkinLeafBody, None).await
            }
            HirStmt::Control(Control::If, block) => self.conditional(block).await,
            HirStmt::Control(Control::Override, fields) => {
                self.skin_part(fields, Tag::OverridePart).await
            }
            HirStmt::Control(Control::Part, fields) => self.skin_part(fields, Tag::PartSkin).await,
            HirStmt::Control(Control::Mask, block) => self.context_mask(block),
            HirStmt::Control(Control::CommandContext, block) => {
                self.block(block, Tag::CommandContext, None).await
            }
            HirStmt::Control(Control::Match, block) => {
                self.match_node(block, tag == Tag::Handler).await
            }
            HirStmt::Control(Control::On(_), block) if native => {
                delayed.push((
                    self.records.len(),
                    block,
                    self.locals.clone(),
                    self.image.tracks.len(),
                ));
                Ok(())
            }
            HirStmt::Control(Control::On(_), block) => self.on(block, node.as_ref()).await,
            HirStmt::Control(Control::Set, block) => self.set(block),
            HirStmt::Control(Control::Spread(_), fields) => {
                if self.kind == DagOwnerKind::AppSkin
                    && !self.style.explicit.iter().any(String::is_empty)
                {
                    self.skin_spread(fields)
                } else {
                    self.expand_spread(fields).await
                }
            }
            HirStmt::Declare(Declaration::Event, fields) => self.event(fields),
            HirStmt::Control(Control::Emit, fields) => self.emit(fields),
            HirStmt::Control(Control::WriteIntent, fields) => self.write_intent(fields),
            HirStmt::Control(Control::Fill(_), block) => {
                self.fill(block, node.as_ref().map(|v| v.0)).await
            }
            HirStmt::Slot(id) => self.slot(id).await,
            HirStmt::Forward(h) => self.forward(h, node.as_ref()).await,
            HirStmt::Control(Control::ExportGroup(_), block) => {
                self.export_group(block, node.as_ref()).await
            }
            HirStmt::Declare(
                kind @ (Declaration::Let
                | Declaration::State
                | Declaration::Computed
                | Declaration::Output),
                block,
            ) => self.local(kind, block),
            HirStmt::Control(Control::For, block) => self.for_loop(block).await,
            HirStmt::Control(op @ (Control::Provide(_) | Control::Consume(_)), block) => {
                self.channel(block, op)
            }
            HirStmt::Node(id) => self.node(id, b.nodes().get(id).ok_or(INVALID)?).await,
            HirStmt::Attr(a) => self.attribute(a, tag, node),
            HirStmt::StateScope(_) | HirStmt::Pattern(_) => Ok(()),
            HirStmt::Rule(_) | HirStmt::SkinMatch(_) => self.style_rule(st, node).await,
            _ => Err(INVALID),
        }
    }
}

fn nested(b: &BodyHir, block: Block, kind: Control) -> Result<Block> {
    b.block(block)
        .ok_or(INVALID)?
        .iter()
        .find_map(|s| match *s {
            HirStmt::Control(c, body) if c == kind => Some(body),
            _ => None,
        })
        .ok_or(INVALID)
}

pub(super) fn local_parts(
    b: &BodyHir,
    block: Block,
) -> Option<(&str, Option<Handle<HirType>>, ExprId)> {
    let mut ty = None;
    let mut name = None;
    let mut value = None;
    for &s in b.block(block)? {
        match s {
            HirStmt::Binder(k) | HirStmt::Label(k) => name = b.text(k),
            HirStmt::Type(t) => ty = Some(t),
            HirStmt::Pattern(p) => {
                if let Some(HirPattern::Bind(sym)) = b.patterns().get(p) {
                    name = b.text(*sym);
                }
            }
            HirStmt::Expr(e) => value = Some(e),
            _ => {}
        }
    }
    Some((name?, ty, value?))
}

pub(super) fn target(b: &BodyHir, block: Block) -> Option<String> {
    b.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k).map(str::to_owned),
        HirStmt::Expr(e) => sema::body_path_string(b, e),
        _ => None,
    })
}

fn block_modifier(b: &BodyHir, block: Block) -> Option<&str> {
    b.block(block)?.iter().find_map(|s| {
        if let HirStmt::Modifier(k) = *s {
            b.text(k)
        } else {
            None
        }
    })
}
fn block_expr(b: &BodyHir, block: Block) -> Result<ExprId> {
    b.block(block)
        .ok_or(INVALID)?
        .iter()
        .find_map(|s| {
            if let HirStmt::Expr(e) = *s {
                Some(e)
            } else {
                None
            }
        })
        .ok_or(INVALID)
}
