//! Choreography transitions, cue records and playback tracks.

use super::*;

impl Owner<'_, '_> {
    pub(super) fn choreography(&mut self, fields: Block) -> Result<()> {
        let b = self.body;
        let name = target(b, fields).ok_or(INVALID)?;
        let root = self.start(Tag::Choreo, Some(&name));
        let condition = block_expr(b, fields)?;
        let digest = b
            .digests()
            .iter()
            .find(|s| s.site == DigestSite::Choreography && s.owner == DigestOwner::Expr(condition))
            .ok_or(INVALID)?
            .digest
            .0;
        let value = self.expr(condition, None)?;
        let ty = value.ty & !NULLABLE_TYPE_BIT;
        let state_count = if ty == TY_BOOL_ID {
            2
        } else {
            let def = self.image.types.get(ty).ok_or(INVALID)?;
            if def.kind != NominalTypeKind::Enum || def.units.len() != def.members.len() {
                return Err(INVALID);
            }
            count(def.members.len())?
        };
        let nullable = value.ty != ty;
        let dag = self.bind(root, "choreography", value, None)?;
        self.rec_mut(root)?
            .payload
            .extend([dag, digest as u32, (digest >> 32) as u32]);
        let mut coverage: Vec<(Vec<u32>, Vec<u32>, bool)> = Vec::new();
        for &stmt in b.block(fields).ok_or(INVALID)? {
            let HirStmt::Motion(Motion::Transition, edge) = stmt else {
                continue;
            };
            let r = self.start(Tag::Edge, None);
            let mut sides = Vec::new();
            for &part in b.block(edge).ok_or(INVALID)? {
                match part {
                    HirStmt::Motion(Motion::States, states) => {
                        let side = self.start(Tag::EdgeStates, None);
                        for &s in b.block(states).ok_or(INVALID)? {
                            let HirStmt::Motion(Motion::State, block) = s else {
                                continue;
                            };
                            let name = block_modifier(b, block)
                                .map(str::to_owned)
                                .or_else(|| target(b, block))
                                .ok_or(INVALID)?;
                            let ordinal = match name.as_str() {
                                "true" if ty == TY_BOOL_ID => 1,
                                "false" if ty == TY_BOOL_ID => 0,
                                "null" if nullable => state_count,
                                "true" | "false" | "null" => return Err(INVALID),
                                _ => {
                                    let member = name.rsplit("::").next().ok_or(INVALID)?;
                                    u32::from(
                                        self.image.types.variant(ty, member).ok_or(INVALID)?.0,
                                    )
                                }
                            };
                            self.rec_mut(side)?.payload.push(ordinal);
                            self.start(Tag::EdgeState, Some(&name));
                        }
                        let record = self.rec_mut(side)?;
                        record.flags = u16::from(record.payload.is_empty());
                        record.payload.sort_unstable();
                        if record
                            .payload
                            .windows(2)
                            .any(|pair| pair.first() == pair.last())
                        {
                            return Err(INVALID);
                        }
                        sides.push(record.payload.clone());
                        self.end(side)?;
                    }
                    HirStmt::Motion(Motion::Handoff, block) => {
                        let rec = self.start(Tag::Handoff, None);
                        let Some(&HirExpr::DotMember { name, args, .. }) =
                            b.exprs().get(block_expr(b, block)?)
                        else {
                            return Err(INVALID);
                        };
                        let flags = match (b.text(name), args.get(b.args())) {
                            (Some("immediate"), Some([])) => 0,
                            (Some("wait_exit"), Some([])) => 1,
                            (Some("overlap"), Some([HirArg::Value(e)])) => {
                                let value = self.expr(*e, Some(TY_DURATION_ID))?;
                                let dag = self.bind(rec, "overlap", value, None)?;
                                self.rec_mut(rec)?.payload.push(dag);
                                2
                            }
                            _ => return Err(INVALID),
                        };
                        self.rec_mut(rec)?.flags = flags;
                    }
                    HirStmt::Motion(Motion::Cue, block) => self.motion_cue(block)?,
                    HirStmt::Motion(Motion::Target, block) => {
                        let node = self.start(Tag::MotionTarget, None);
                        let Some(&HirExpr::HandleRef(h)) = b.exprs().get(block_expr(b, block)?)
                        else {
                            return Err(INVALID);
                        };
                        self.rec_mut(node)?.handle = b.text(h).map(str::to_owned);
                        for &s in b.block(block).ok_or(INVALID)? {
                            match s {
                                HirStmt::Expr(_) => (),
                                HirStmt::Motion(kind @ (Motion::Play | Motion::Tween), track) => {
                                    self.play_track(track, kind == Motion::Play)?
                                }
                                _ => return Err(INVALID),
                            }
                        }
                        self.end(node)?;
                    }
                    _ => return Err(INVALID),
                }
            }
            let [from, to]: [Vec<u32>; 2] = sides.try_into().map_err(|_| INVALID)?;
            let wildcard = from.is_empty() || to.is_empty();
            if (from.is_empty() && to.is_empty()) || (from.len() == 1 && from == to) {
                return Err(INVALID);
            }
            coverage.push((from, to, wildcard));
            self.end(r)?;
        }
        for (i, (from, to, wildcard)) in coverage.iter().enumerate() {
            // Only equal-rank edges compete. A shared diagonal is not a transition.
            for (prev_from, prev_to, rank) in coverage.iter().take(i) {
                if wildcard == rank && overlaps(from, to, prev_from, prev_to) {
                    if *wildcard && from.is_empty() != prev_from.is_empty() {
                        let (sources, destinations) = if from.is_empty() {
                            (prev_from, to)
                        } else {
                            (from, prev_to)
                        };
                        if sources.iter().all(|x| {
                            destinations.iter().all(|y| {
                                x == y
                                    || coverage.iter().any(|(a, b, w)| {
                                        !w && a.binary_search(x).is_ok()
                                            && b.binary_search(y).is_ok()
                                    })
                            })
                        }) {
                            continue;
                        }
                    }
                    return Err(INVALID);
                }
            }
        }
        self.end(root)
    }
    fn motion_cue(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let rec = self.start(Tag::MotionCue, None);
        let mut asset = u32::MAX;
        let mut delay = u32::MAX;
        let mut haptic = u32::MAX;
        let mut param = u32::MAX;
        for &s in b.block(block).ok_or(INVALID)? {
            match s {
                HirStmt::Argument(id) => {
                    let (key, e, slot, hint) = match *b.args().get(id.index()).ok_or(INVALID)? {
                        HirArg::Value(e) => (None, e, &mut asset, Some(TY_ASSET_CUE_ID)),
                        HirArg::Named(k, e) if b.text(k) == Some("haptic") => {
                            (Some("haptic"), e, &mut haptic, None)
                        }
                        HirArg::Named(k, e) if b.text(k) == Some("param") => {
                            (Some("param"), e, &mut param, None)
                        }
                        _ => return Err(INVALID),
                    };
                    if *slot != u32::MAX {
                        return Err(INVALID);
                    }
                    let arg = self.start(Tag::Arg, key);
                    let value = self.expr(e, hint)?;
                    *slot = self.bind(arg, "cue", value, None)?;
                }
                HirStmt::Expr(e) => {
                    let value = self.expr(e, Some(TY_DURATION_ID))?;
                    delay = self.bind(rec, "delay", value, None)?;
                }
                _ => return Err(INVALID),
            }
        }
        if asset == u32::MAX {
            return Err(INVALID);
        }
        self.rec_mut(rec)?
            .payload
            .extend([asset, delay, haptic, param]);
        self.end(rec)
    }
    fn play_track(&mut self, block: Block, play: bool) -> Result<()> {
        let b = self.body;
        let (name, hash, frames, mut flags) = if play {
            let name = target(b, block).ok_or(INVALID)?;
            let def = self
                .resolver
                .universe
                .resolve(self.origin.file, &name)
                .ok_or(INVALID)?;
            let frames = *self.image.owners.get(&def.owner).ok_or(INVALID)?;
            (
                name,
                blake3_64(def.name.as_bytes()),
                frames,
                ROM_MOTION_CHOREOGRAPHY,
            )
        } else {
            let prop = target(b, block).ok_or(INVALID)?;
            let prop = prop.trim_start_matches('.');
            let name = format!(".{prop}");
            let hash = blake3_64(name.as_bytes());
            (
                name,
                hash,
                u16::MAX,
                ROM_MOTION_TRANSITION | ROM_MOTION_CHOREOGRAPHY,
            )
        };
        let rec = self.start(Tag::Track, Some(&name));
        let mut refs = [u32::MAX; 5];
        let mut timing = [0f32, 0., 1.];
        for &stmt in b.block(block).ok_or(INVALID)? {
            let (key, field, tag) = match stmt {
                HirStmt::Expr(_) | HirStmt::Label(_) | HirStmt::Binder(_) => continue,
                HirStmt::Motion(Motion::TrackField, f) => {
                    (block_modifier(b, f).ok_or(INVALID)?, f, Tag::TrackField)
                }
                HirStmt::Motion(Motion::Offset, f) => ("delay", f, Tag::TrackOffset),
                _ => return Err(INVALID),
            };
            let idx = self.start(tag, None);
            let e = block_expr(b, field)?;
            let v = self.expr(e, property_type(key))?;
            if key == "phase" {
                flags |= match sema::dot_member_name(b, e) {
                    Some("enter") => ROM_MOTION_ENTER | (2 << ROM_MOTION_FILL_SHIFT),
                    Some("exit") => ROM_MOTION_EXIT | (1 << ROM_MOTION_FILL_SHIFT),
                    _ => 0,
                };
            }
            let dag = self.bind(idx, key, v, None)?;
            if let Some(n) = ["duration", "delay", "iterations", "curve", "restart"]
                .iter()
                .position(|&k| k == key)
            {
                *refs.get_mut(n).ok_or(INVALID)? = dag;
                if let Some(dst) = timing.get_mut(n)
                    && let Some(v) = self.image.dags.get(dag as usize).map(|d| &d.root)
                    && let E::Constant(Constant::Bits(bits)) = v.kind
                {
                    *dst = if v.ty == TY_INT_ID {
                        (bits as i64) as f32
                    } else {
                        f64::from_bits(bits) as f32
                    };
                }
            }
        }
        self.end(rec)?;
        let bytes = &mut self.image.tracks;
        words(bytes, timing.map(f32::to_bits));
        halves(bytes, [flags, self.id]);
        bytes.extend(hash.to_le_bytes());
        halves(bytes, [frames, 0]);
        words(bytes, [count(rec)?]);
        words(bytes, refs);
        Ok(())
    }
}
fn overlaps(from: &[u32], to: &[u32], prev_from: &[u32], prev_to: &[u32]) -> bool {
    // Empty sides denote wildcards. Two distinct shared states suffice to
    // establish an off-diagonal pair without expanding the Cartesian product.
    fn shared<'a>(mut a: &'a [u32], mut b: &'a [u32]) -> impl Iterator<Item = u32> + 'a {
        if a.is_empty() {
            std::mem::swap(&mut a, &mut b);
        }
        a.iter()
            .copied()
            .filter(move |x| b.is_empty() || b.binary_search(x).is_ok())
            .take(2)
    }
    if from.is_empty() && prev_from.is_empty() {
        return shared(to, prev_to).next().is_some();
    }
    if to.is_empty() && prev_to.is_empty() {
        return shared(from, prev_from).next().is_some();
    }
    shared(from, prev_from).any(|a| shared(to, prev_to).any(|b| a != b))
}
