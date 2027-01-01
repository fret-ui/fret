//! Template and state table serialization, including staged Mod overrides.

use super::*;

pub(in crate::hir_emit) struct BuiltOverride {
    pub name: String,
    pub part: String,
    pub id: u16,
    pub origin: OwnerId,
    pub caps: u16,
    pub peak: u8,
    pub guards: Vec<u32>,
    pub tracks: Vec<u8>,
    pub bindings: Vec<Binding>,
    pub records: Vec<Record>,
}

impl Owner<'_, '_> {
    // Match the loader's sibling scopes. Branches are transparent and inactive
    // arms participate in correspondence just like the selected arm.
    fn loop_symbols(&mut self) -> Result<()> {
        let mut scopes = Vec::new();
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for (index, record) in self.records.iter().enumerate() {
            while scopes.last().is_some_and(|&(_, end)| end <= index) {
                scopes.pop();
            }
            if record.tag == Tag::ForNode {
                let [_, _, _, _, _, lo, hi] = record.payload.as_slice() else {
                    return Err(INVALID);
                };
                groups
                    .entry((scopes.last().copied(), *lo, *hi))
                    .or_default()
                    .push(index);
            }
            if matches!(record.tag, Tag::Node | Tag::ForNode | Tag::FillSlot) {
                scopes.push((index, index.checked_add(record.size as usize).ok_or(CAP)?));
            }
        }
        for members in groups.values().filter(|group| group.len() > 1) {
            let mut hash = crate::Blake3Hasher::new();
            let mut seen = BTreeSet::new();
            for &index in members {
                let digest = self.rec(index)?.correspondence.ok_or(INVALID)?;
                seen.insert(digest);
                hash.update(&digest);
            }
            if seen.len() == members.len() {
                let symbol = format!("loop-group:{}", crate::public_interface::digest_hex(hash));
                for &index in members {
                    self.rec_mut(index)?.name = Some(symbol.clone());
                }
            }
        }
        Ok(())
    }

    pub(in crate::hir_emit) fn write(mut self, name: &str, bytes: &mut Vec<u8>) -> Result<()> {
        self.loop_symbols()?;
        let image = self.image;
        if self.kind != DagOwnerKind::ModOverride {
            halves(bytes, [self.id, self.kind as u16]);
            words(
                bytes,
                [
                    image.strings.id(name)?,
                    count(self.bindings.len())?,
                    count(self.records.len())?,
                ],
            );
        } else {
            words(bytes, [count(self.records.len())?]);
        }
        for mut r in self.records {
            for entry in r.entries {
                r.payload.push(image.strings.id(&entry)?);
            }
            for (at, symbol) in r.symbols {
                *r.payload.get_mut(at).ok_or(INVALID)? = image.strings.id(&symbol)?;
            }
            for (at, raw_ty) in r.type_patches {
                let types = image.encoded.as_ref().ok_or(INVALID)?;
                *r.payload.get_mut(at).ok_or(INVALID)? =
                    u32::from(types.id(raw_ty).ok_or(INVALID)?);
            }
            halves(bytes, [r.tag as u16, short(r.refs.len())?]);
            let mut id = |name: Option<String>| name.map_or(Ok(u32::MAX), |n| image.strings.id(&n));
            if let Some(leaf) = r.attachment {
                words(bytes, [1, 0, leaf.raw()?]);
            } else {
                words(bytes, [r.size, id(r.name)?, id(r.handle)?]);
            }
            halves(bytes, [r.flags, short(r.payload.len())?]);
            words(bytes, r.refs);
            words(bytes, r.payload);
        }
        for b in self.bindings {
            let expr = &image.dags.get(b.dag as usize).ok_or(INVALID)?.root;
            let (pool, handle) = image
                .metric_refs
                .get(&b.dag)
                .map(|&id| (5, id))
                .or_else(|| image.static_refs.get(&b.dag).copied())
                .unwrap_or_default();
            words(bytes, [image.strings.id(&b.name)?, b.dag]);
            let types = image.encoded.as_ref().ok_or(INVALID)?;
            let ty = types.id(expr.ty).ok_or(INVALID)?;
            halves(bytes, [b.slot, ty]);
            bytes.extend([0, pool, 0, 0]);
            words(bytes, [handle]);
        }
        Ok(())
    }

    pub(in crate::hir_emit) fn table(
        &self,
        t: &sema::lut::StateTable,
        bytes: &mut Vec<u8>,
    ) -> Result<()> {
        // All LUTs in the section share the header stride.
        let lut_wide = self.image.wide;
        let dense = guards::dense(t, lut_wide)?;
        let id = *self.image.skins.get(&self.origin).ok_or(INVALID)?;
        let variants = t.axes.iter().product();
        let params = short(t.axes.len())?;
        let rows = short(dense.rows.len())?;
        let entries = short(dense.entries.len())?;
        if lut_wide {
            let mask = PseudoStateMask::from_raw(dense.mask)?;
            bytes.extend(
                SkinLutHeader::default()
                    .with(|h| {
                        h.owner = self.id;
                        h.variants = variants;
                        h.param_count = params;
                        h.row_count = rows;
                        h.entry_count = entries;
                        h.pseudo_mask = mask;
                        h.id = id;
                    })
                    .encode_20b(),
            );
        } else {
            halves(
                bytes,
                [self.id, dense.mask as u16, variants, params, rows, entries],
            );
            words(bytes, [id]);
        }
        for (&(slot, ty), &n) in self.params.iter().zip(&t.axes) {
            halves(
                bytes,
                [
                    slot,
                    self.image
                        .encoded
                        .as_ref()
                        .and_then(|types| types.id(ty))
                        .ok_or(INVALID)?,
                    n,
                    0,
                ],
            );
        }
        for row in &dense.rows {
            words(bytes, [count(row.len())?]);
            for &(idx, dynamic) in row {
                words(
                    bytes,
                    [*self.guards.get(idx).ok_or(INVALID)?, dynamic.into()],
                );
            }
        }
        halves(bytes, dense.entries);
        Ok(())
    }
}

// The ABI accelerates conjunctions of positive and negative pseudo-state tests.
// More general guards retain a DAG reference and no prefilter.
fn pseudo_masks(expr: &Expr) -> Option<[u32; 2]> {
    let mut masks = [0; 2];
    let mut pending = vec![expr];
    let mut seen = std::collections::HashSet::new();
    while let Some(expr) = pending.pop() {
        if !seen.insert(expr.id()) {
            continue;
        }
        match &expr.kind {
            E::Load {
                opcode: OP_LOAD_PSEUDO_STATE,
                a,
                b,
            } => masks[0] |= u32::from(*a) | u32::from(*b) << 16,
            E::Unary {
                opcode: OP_PURE_ARITH,
                mode: dag::ARITH_NOT,
                value,
            } => match value.kind {
                E::Load {
                    opcode: OP_LOAD_PSEUDO_STATE,
                    a,
                    b,
                } => masks[1] |= u32::from(a) | u32::from(b) << 16,
                _ => return None,
            },
            E::Branch { condition, yes, no }
                if matches!(no.kind, E::Constant(Constant::Bits(0))) =>
            {
                pending.extend([yes, condition]);
            }
            _ => return None,
        }
    }
    Some(masks)
}

impl Image {
    /// Phase 2 (Mod): Build override owners, DAGs, guards, and per-override motion tracks
    /// before type encoding & final serialization.
    pub(in crate::hir_emit) fn build_overrides(
        &mut self,
        i: &Inputs,
        resolver: &mut HirResolver<'_>,
        patches: &[OwnerId],
        target: Option<PackageId>,
        admission: &mut StaticAdmissionSummary,
    ) -> Result<Vec<BuiltOverride>> {
        let mut parts = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut pending: Vec<crate::query::FileId> = target
            .and_then(|p| i.specs.get(&p))
            .map(|spec| {
                spec.entry
                    .into_iter()
                    .chain(spec.exports.values().copied())
                    .collect()
            })
            .unwrap_or_default();
        let mut endpoints = BTreeMap::<(&str, &str), usize>::new();
        while let Some(file) = pending.pop() {
            if !seen.insert(file) {
                continue;
            }
            let Some(scope) = i.scopes.get(&file) else {
                continue;
            };
            pending.extend(scope.direct_imports.values().copied());
            let Some(snap) = i.snapshots.get(&file) else {
                continue;
            };
            let Some(lib) = i.libraries.get(&scope.package) else {
                continue;
            };
            for (_, h) in snap.items().items().iter() {
                if let Some(c) = lib.component(OwnerId::new(file, h.key)) {
                    for part in c.contract.parts.keys() {
                        *endpoints.entry((c.name(), part)).or_default() += 1;
                    }
                }
            }
        }

        for &origin in patches {
            let name = i
                .tables
                .get(&origin.file)
                .and_then(|t| t.mod_overrides.get(&origin))
                .ok_or(INVALID)?;
            let (_, _, body) = resolver.universe.body(origin).ok_or(INVALID)?;
            let scope = nested(body, body.root().fields, Control::Scope)?;
            for &stmt in body.block(scope).ok_or(INVALID)? {
                let HirStmt::Control(Control::Part, p) = stmt else {
                    return Err(INVALID);
                };
                let part = body
                    .block(p)
                    .ok_or(INVALID)?
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Label(n) | HirStmt::Binder(n) => body.text(n),
                        _ => None,
                    })
                    .ok_or(INVALID)?;
                let block = nested(body, p, Control::Scope)?;
                let mut caps = 0;
                sema::resolve::collect_style_block_caps(
                    resolver.universe,
                    origin.file,
                    body,
                    block,
                    &mut caps,
                );
                let mut endpoint = name.clone();
                if let Some(pkg) = target {
                    let sym = sema::lut::override_target(i, origin, pkg, name).ok_or(INVALID)?;
                    let c = i
                        .libraries
                        .get(&sym.package)
                        .and_then(|lib| lib.component(sym.owner))
                        .ok_or(INVALID)?;
                    endpoint = c.name().to_owned();
                    if c.contract
                        .parts
                        .keys()
                        .any(|key| endpoints.get(&(c.name(), key)).is_some_and(|&n| n > 1))
                    {
                        let spec = i.specs.get(&sym.package).ok_or(INVALID)?;
                        let rel = i
                            .paths
                            .get(&sym.owner.file)
                            .ok_or(INVALID)?
                            .strip_prefix(&spec.root)
                            .ok_or(INVALID)?
                            .trim_start_matches('/');
                        endpoint = format!("{}/{rel}::{}", spec.name, c.name());
                    }
                    if caps & !c.contract.parts.get(part).copied().ok_or(INVALID)? != 0 {
                        self.diagnostic = Some(CompilerDiagnostic::error(
                            "E412",
                            resolver.universe.path(origin.file),
                            None,
                            format!("Mod override exceeds the capabilities of {name}.{part}"),
                        ));
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                // Assign distinct `owner_id` across every part block, including multiple parts
                // inside the same `@mod override`.
                let id = short(self.owners.len().checked_add(parts.len()).ok_or(CAP)?)?;
                if parts
                    .insert((endpoint, part.to_owned()), (id, origin, body, block, caps))
                    .is_some()
                {
                    return Err(INVALID);
                }
            }
        }

        let mut built = Vec::with_capacity(parts.len());
        for ((name, part), (id, origin, body, block, caps)) in parts {
            let saved_tracks = std::mem::take(&mut self.tracks);
            let mut owner = Owner {
                id,
                origin,
                kind: DagOwnerKind::ModOverride,
                body,
                defaults: None,
                image: self,
                resolver,
                locals: BTreeMap::new(),
                bindings: Vec::new(),
                guards: Vec::new(),
                params: Vec::new(),
                records: Vec::new(),
                depth: 0,
                style: Default::default(),
                pruned_ifs: HashMap::new(),
            };
            owner.emit_records(RecordJob::Block(block, Tag::ModPartBody, None))?;
            let part_tracks = std::mem::replace(&mut owner.image.tracks, saved_tracks);
            let track_count = part_tracks.len() / ROM_MOTION_TRACK_LEN;
            let peak = sema::expr::hir_mod_track_peak(body, origin, block, owner.resolver)
                .map_err(|()| LoadError::ModPolicyOrBoundsViolation)?;
            if peak > 4 || usize::from(peak) > track_count {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            admission.concurrent_anim_tracks = admission
                .concurrent_anim_tracks
                .checked_add(u16::from(peak))
                .ok_or(CAP)?;
            built.push(BuiltOverride {
                name,
                part,
                id,
                origin,
                caps,
                peak,
                guards: owner.guards,
                tracks: part_tracks,
                bindings: owner.bindings,
                records: owner.records,
            });
        }
        Ok(built)
    }

    /// Phase 4 (Mod): Serialize `SectionKind::ModOverrides` after `EncodedTypes` is frozen.
    pub(in crate::hir_emit) fn finish_overrides(
        &mut self,
        resolver: &mut HirResolver<'_>,
        built: Vec<BuiltOverride>,
    ) -> Result<Section> {
        let len = count(built.len())?;
        let mut bytes = Vec::new();
        let wide = self.wide;
        let flags = if wide && len != 0 {
            MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK
        } else {
            0
        };
        words(&mut bytes, [len, flags, 0, 0]);
        for part in built {
            let track_count = count(part.tracks.len() / ROM_MOTION_TRACK_LEN)?;
            bytes.extend(blake3_64(part.name.as_bytes()).to_le_bytes());
            bytes.extend(blake3_64(part.part.as_bytes()).to_le_bytes());
            bytes.extend([u8::try_from(part.caps).map_err(|_| INVALID)?, part.peak]);
            halves(&mut bytes, [part.id]);
            words(
                &mut bytes,
                [
                    count(part.guards.len())?,
                    count(part.bindings.len())?,
                    track_count,
                ],
            );
            for &dag in &part.guards {
                let root = &self.dags.get(dag as usize).ok_or(INVALID)?.root;
                let masks = pseudo_masks(root).unwrap_or_default();
                if wide {
                    words(&mut bytes, masks);
                } else {
                    halves(&mut bytes, masks.map(|mask| mask as u16));
                }
                words(&mut bytes, [dag]);
            }
            bytes.extend(&part.tracks);
            let (_, _, body) = resolver.universe.body(part.origin).ok_or(INVALID)?;
            Owner {
                id: part.id,
                origin: part.origin,
                kind: DagOwnerKind::ModOverride,
                body,
                defaults: None,
                image: self,
                resolver,
                locals: BTreeMap::new(),
                bindings: part.bindings,
                guards: Vec::new(),
                params: Vec::new(),
                records: part.records,
                depth: 0,
                style: Default::default(),
                pruned_ifs: HashMap::new(),
            }
            .write(&part.name, &mut bytes)?;
        }
        Ok(section(SectionKind::ModOverrides, len, bytes))
    }
}
