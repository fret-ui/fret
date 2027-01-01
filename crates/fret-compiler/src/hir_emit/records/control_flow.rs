//! Local bindings, conditionals, loops and pattern matching.

use super::*;

impl Owner<'_, '_> {
    pub(super) fn local(&mut self, kind: Declaration, block: Block) -> Result<()> {
        if kind == Declaration::Let
            && self
                .image
                .owner_ranks
                .get(&self.id)
                .and_then(|rank| self.image.projections.get(rank))
                .is_some_and(|p| p.omitted_lets.contains(&block))
        {
            return Ok(());
        }
        let (name, annotation, value) = local_parts(self.body, block).ok_or(INVALID)?;
        let ty = annotation.and_then(|t| self.image.annotations.get(&(self.origin, t)).copied());
        let tag = match kind {
            Declaration::Let => Tag::Let,
            Declaration::State => Tag::State,
            Declaration::Output => Tag::Out,
            _ => Tag::Computed,
        };
        let (root, v) = if tag == Tag::Let {
            let v = self.expr(value, ty)?;
            let root = self.start(tag, None);
            self.binder(name)?;
            (root, v)
        } else {
            let root = self.start(tag, Some(name));
            (root, self.expr_with_split(value, ty, Some(root))?)
        };
        if tag == Tag::Let
            && (self.origin.local.kind == ItemKind::Skin
                || Some(v.ty) == self.image.text_style_ty && metrics::style_selection(&v).is_some())
        {
            if let Some(entry) = sema::lut::let_binding(self.body, block) {
                self.style.lets.push(entry);
            }
            self.locals.insert(name.into(), v);
            return self.end(root);
        }
        let slot = self.image.next_state;
        self.image.next_state = slot.checked_add(1).ok_or(CAP)?;
        let ty = ty.unwrap_or(v.ty);
        if tag == Tag::State {
            self.survivor(root, name, ty, slot)?;
        }
        self.bind(
            root,
            if tag == Tag::Let { "let" } else { name },
            v,
            Some(slot),
        )?;
        self.end(root)?;
        self.locals.insert(
            name.into(),
            Expr::new(
                ty,
                E::Load {
                    opcode: OP_LOAD_STATE,
                    a: slot,
                    b: 0,
                },
            ),
        );
        Ok(())
    }

    pub(super) fn survivor(&mut self, root: usize, name: &str, ty: u16, slot: u16) -> Result<()> {
        let base = self
            .records
            .first()
            .and_then(|r| r.name.as_deref())
            .ok_or(INVALID)?;
        let stable = if self.image.max_depths.contains_key(&self.origin) {
            blake3_64(format!("{base}#{}::{name}", self.depth).as_bytes())
        } else {
            blake3_64(format!("{base}::{name}").as_bytes())
        };
        let bytes = &mut self.image.survivors;
        bytes.extend(stable.to_le_bytes());
        bytes.extend(self.image.types.abi_hash(ty).to_le_bytes());
        halves(bytes, [self.id, slot, 0, 0]);
        let r = self.rec_mut(root)?;
        let pos = r.payload.len();
        r.type_patches.push((pos, ty));
        r.payload.push(0);
        Ok(())
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn conditional(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let old = self.locals.clone();
        let handler = b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .any(|s| matches!(s, HirStmt::Control(Control::Handler, _)));
        let root = self.start(if handler { Tag::IfHandler } else { Tag::IfNode }, None);
        let mut scopes = b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Control(Control::Scope | Control::Handler, s) => Some(s),
                _ => None,
            });
        let cond = self.start(Tag::IfCond, None);
        let test = b.block(scopes.next().ok_or(INVALID)?).ok_or(INVALID)?;
        let recursive = self.pruned_ifs.get(&block).copied();
        let value = match *test {
            [HirStmt::Expr(_)] if recursive.is_some() => Expr::new(
                TY_BOOL_ID,
                E::Constant(Constant::Bits(u64::from(recursive == Some(true)))),
            ),
            [HirStmt::Expr(e)] => self.expr(e, Some(TY_BOOL_ID))?,
            [HirStmt::Control(Control::IfLet, s)] => {
                self.rec_mut(root)?.flags = 1;
                let let_id = self.start(Tag::IfLet, None);
                let [HirStmt::Pattern(p), HirStmt::Expr(e)] = *b.block(s).ok_or(INVALID)? else {
                    return Err(INVALID);
                };
                let HirPattern::Bind(sym) = *b.patterns().get(p).ok_or(INVALID)? else {
                    return Err(INVALID);
                };
                let pat = self.start(Tag::Pattern, None);
                let case = self.start(Tag::Case, None);
                self.start(Tag::LocalBind, b.text(sym));

                self.end(case)?;
                self.end(pat)?;
                self.end(let_id)?;
                let v = self.expr(e, None)?;
                let unary = |ty, opcode, mode, value| {
                    Expr::new(
                        ty,
                        E::Unary {
                            opcode,
                            mode,
                            value,
                        },
                    )
                };
                self.locals.insert(
                    b.text(sym).ok_or(INVALID)?.into(),
                    unary(v.ty & !NULLABLE_TYPE_BIT, OP_UNWRAP_OPT, 0, v.clone()),
                );
                unary(
                    TY_BOOL_ID,
                    OP_PURE_ARITH,
                    dag::ARITH_NOT,
                    unary(TY_BOOL_ID, OP_IS_NULL, 0, v),
                )
            }
            _ => return Err(INVALID),
        };
        let test = self.bind(cond, "if", value, None)?;
        if self.rec(root)?.flags == 1 {
            let index = *self.rec(cond)?.refs.first().ok_or(INVALID)?;
            self.rec_mut(cond + 1)?.refs.push(index);
        }
        self.end(cond)?;
        let yes = count(self.records.len())?;
        if recursive == Some(false) {
            self.start(Tag::Body, None);
        } else {
            self.block(
                scopes.next().ok_or(INVALID)?,
                if handler { Tag::Handler } else { Tag::Body },
                None,
            )
            .await?;
        }
        self.locals = old;
        let mut no = u32::MAX;
        for &st in b.block(block).ok_or(INVALID)? {
            if recursive != Some(true)
                && let HirStmt::Control(Control::Else, other) = st
            {
                let r = self.start(
                    if handler {
                        Tag::ElseHandler
                    } else {
                        Tag::ElseNode
                    },
                    None,
                );
                no = count(r)?;
                for &s in b.block(other).ok_or(INVALID)? {
                    match s {
                        HirStmt::Control(Control::Scope | Control::Handler, body) => {
                            self.block(body, if handler { Tag::Handler } else { Tag::Body }, None)
                                .await?
                        }
                        HirStmt::Control(Control::If, nested) => {
                            self.child(RecordJob::Conditional(nested)).await?;
                        }
                        _ => return Err(INVALID),
                    }
                }
                self.end(r)?;
            }
        }
        self.rec_mut(root)?.payload.extend([test, yes, no]);
        self.end(root)
    }
}

impl Owner<'_, '_> {
    pub(in crate::hir_emit) fn binder(&mut self, name: &str) -> Result<()> {
        let p = self.start(Tag::LetPattern, None);
        self.start(Tag::LocalBind, Some(name));
        self.end(p)
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn for_loop(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let old = self.locals.clone();
        let root = self.start(Tag::ForNode, None);
        self.rec_mut(root)?.correspondence = b.exact().iter().find_map(|d| match *d {
            ExactDigest::Correspondence(DigestOwner::Block(owner), digest) if owner == block => {
                Some(digest)
            }
            _ => None,
        });
        let source = nested(b, block, Control::Source)?;
        let digest = b
            .digests()
            .iter()
            .find(|site| {
                site.owner == DigestOwner::Block(source) && site.site == DigestSite::LoopHeader
            })
            .ok_or(INVALID)?
            .digest
            .0;
        let mut expressions = b.block(source).ok_or(INVALID)?.iter().filter_map(|s| {
            if let HirStmt::Expr(e) = s {
                Some(*e)
            } else {
                None
            }
        });
        let virtual_source = b.block(source).ok_or(INVALID)?.iter().find_map(|s| {
            if let HirStmt::Attach(id) = *s {
                Some(id)
            } else {
                None
            }
        });
        let list = if let Some(a) = virtual_source {
            self.rec_mut(root)?.flags = 1;
            let args = b
                .attachments()
                .get(a)
                .ok_or(INVALID)?
                .args
                .get(b.args())
                .ok_or(INVALID)?;
            let Some(&HirArg::Value(adapter)) = args.first() else {
                return Err(INVALID);
            };
            self.expr(adapter, None)?
        } else {
            self.expr(expressions.next().ok_or(INVALID)?, None)?
        };
        let grid = virtual_source
            .and_then(|a| b.attachments().get(a))
            .and_then(|a| a.args.get(b.args()))
            .is_some_and(|args| {
                args.iter().any(|arg| {
                    matches!(arg, HirArg::Named(k, _) if matches!(b.text(*k), Some("row_extent" | "col_extent")))
                })
            });
        let elem = self.image.types.list_elem(list.ty).ok_or(INVALID)?;
        let (elem, index_ty) = if grid {
            (
                self.image.types.virtual_cell(elem).map_err(|_| CAP)?,
                self.image.types.tuple([TY_INT_ID; 2]).map_err(|_| CAP)?,
            )
        } else {
            (elem, TY_INT_ID)
        };
        let mut slots = [u32::MAX; 2];
        for (idx, p) in b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .filter_map(|s| {
                if let HirStmt::Pattern(p) = s {
                    Some(*p)
                } else {
                    None
                }
            })
            .enumerate()
        {
            let slot = self.image.next_slot;
            self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
            let value = Expr::new(
                if idx == 0 { elem } else { index_ty },
                E::Load {
                    opcode: OP_LOAD_PARAM,
                    a: slot,
                    b: 0,
                },
            );
            match *b.patterns().get(p).ok_or(INVALID)? {
                HirPattern::Bind(k) => {
                    let name = b.text(k).ok_or(INVALID)?;
                    self.binder(name)?;
                    if name == "_" {
                        continue;
                    }
                    self.locals.insert(name.into(), value);
                }
                HirPattern::Tuple(fields) => {
                    let rec = self.start(Tag::LetPattern, None);
                    for &s in b.block(fields).ok_or(INVALID)? {
                        if let HirStmt::Pattern(child) = s
                            && let Some(HirPattern::Bind(n)) = b.patterns().get(child)
                        {
                            self.start(Tag::LocalBind, b.text(*n));
                        }
                    }
                    self.end(rec)?;
                    self.pattern(p, &value)?;
                }
                _ => return Err(INVALID),
            }
            *slots.get_mut(idx).ok_or(INVALID)? = slot.into();
        }
        let r = self.start(Tag::ForSource, None);
        if let Some(a) = virtual_source {
            self.directive(a)?;
            self.end(r)?;
        }
        let list = self.bind(r, "for", list, None)?;
        if virtual_source.is_some() {
            let binding = *self.rec(r)?.refs.first().ok_or(INVALID)?;
            self.rec_mut(r + 1)?.refs.push(binding);
        }
        let key = if let Some(e) = expressions.next() {
            let value = self.expr(e, None)?;
            self.bind(r, "key", value, None)?
        } else {
            u32::MAX
        };
        for &stmt in b.block(block).ok_or(INVALID)? {
            if let HirStmt::Attach(id) = stmt {
                self.directive(id)?;
            }
        }
        let body = count(self.records.len())?;
        self.rec_mut(root)?.payload.extend([
            list,
            key,
            body,
            slots[0],
            slots[1],
            digest as u32,
            (digest >> 32) as u32,
        ]);
        self.block(nested(b, block, Control::Scope)?, Tag::Body, None)
            .await?;
        self.locals = old;
        self.end(root)
    }
}

impl Owner<'_, '_> {
    // Only the outer pattern resolves to the arm binding. Payloads have their own subtrees.
    fn pattern_records(&mut self, p: Handle<HirPattern>, binding: Option<u32>) -> Result<()> {
        crate::hir::worklist::run(self, (p, binding), async |mut frame, (p, binding)| {
            let b = frame.body;
            let pat = frame.start(Tag::Pattern, None);
            let case = frame.start(Tag::Case, None);
            frame.rec_mut(pat)?.refs.extend(binding);
            frame.rec_mut(case)?.refs.extend(binding);
            match *b.patterns().get(p).ok_or(INVALID)? {
                HirPattern::Variant(e, args, _) => {
                    let tag = if sema::dot_member_name(b, e).is_some() {
                        Tag::DotCase
                    } else {
                        Tag::VariantName
                    };
                    let variant = frame.start(tag, None);
                    frame.rec_mut(variant)?.refs.extend(binding);
                    for &stmt in b.block(args).ok_or(INVALID)? {
                        let HirStmt::Pattern(arg) = stmt else {
                            continue;
                        };
                        let (name, child) = match *b.patterns().get(arg).ok_or(INVALID)? {
                            HirPattern::Named(k, child) => (b.text(k), child),
                            _ => (None, arg),
                        };
                        let item = frame.start(Tag::PatArg, name);
                        frame.child((child, None)).await?;
                        frame.end(item)?;
                    }
                    frame.end(variant)?;
                }
                HirPattern::Bind(k) => {
                    let local = frame.start(Tag::LocalBind, b.text(k));
                    frame.rec_mut(local)?.refs.extend(binding);
                }
                _ => {}
            }
            frame.end(case)?;
            frame.end(pat)
        })
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn match_node(&mut self, block: Block, handler: bool) -> Result<()> {
        let b = self.body;
        let root = self.start(
            if handler {
                Tag::MatchHandler
            } else {
                Tag::MatchNode
            },
            None,
        );
        let (first, arms) = b
            .block(block)
            .ok_or(INVALID)?
            .split_first()
            .ok_or(INVALID)?;
        let HirStmt::Expr(input) = *first else {
            return Err(INVALID);
        };
        let value = self.expr(input, None)?;
        let (dag, value) = if handler {
            // A handler snapshots the scrutinee before any arm can mutate state.
            let slot = self.image.next_state;
            self.image.next_state = slot.checked_add(1).ok_or(CAP)?;
            let ty = value.ty;
            let dag = self.bind(root, "match", value, Some(slot))?;
            (
                dag,
                Expr::new(
                    ty,
                    E::Load {
                        opcode: OP_LOAD_STATE,
                        a: slot,
                        b: 0,
                    },
                ),
            )
        } else {
            (self.bind(root, "match", value.clone(), None)?, value)
        };
        self.rec_mut(root)?
            .payload
            .extend([dag, count(root + 1)?, count(arms.len())?]);
        for &arm in arms {
            let HirStmt::Control(Control::Arm, arm) = arm else {
                return Err(INVALID);
            };
            let [HirStmt::Pattern(p), HirStmt::Control(kind, body)] =
                *b.block(arm).ok_or(INVALID)?
            else {
                return Err(INVALID);
            };
            let r = self.start(
                if handler {
                    Tag::HandlerArm
                } else {
                    Tag::NodeArm
                },
                None,
            );
            let outer = self.locals.clone();
            let test = self.pattern(p, &value)?;
            let dag = self.bind(r, "arm", test, None)?;
            let binding = *self.rec(r)?.refs.first().ok_or(INVALID)?;
            self.pattern_records(p, Some(binding))?;
            let idx = count(self.records.len())?;
            self.rec_mut(r)?.payload.extend([dag, idx]);
            match kind {
                Control::Scope => self.block(body, Tag::Body, None).await?,
                Control::Handler => self.block(body, Tag::Handler, None).await?,
                Control::Emit => self.emit(body)?,
                Control::Set => self.set(body)?,
                Control::WriteIntent => self.write_intent(body)?,
                _ => return Err(INVALID),
            }
            self.locals = outer;
            self.end(r)?;
        }
        self.end(root)
    }
}
