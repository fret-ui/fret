//! Skin summaries and capability collection for parts, attachments and keyframes.

use super::*;
use crate::{
    hir::{Control, HirAttr},
    sema::property_caps_hir,
};

impl<'a> HirResolver<'a> {
    pub(super) fn resolve_skin_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> SkinSummary {
        let mut parameters = Vec::new();
        let mut root_caps = 0u16;
        let mut part_caps = BTreeMap::new();
        let mut spreads = Vec::new();

        for stmt in body.block(body.root().fields).unwrap_or_default() {
            match *stmt {
                HirStmt::Param(pid) => {
                    if let Some(p) = body.params().get(pid) {
                        let pname = body.text(p.name).unwrap_or_default().to_owned();
                        let ty =
                            p.ty.map(|t| {
                                self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new())
                            })
                            .unwrap_or_else(|| self.types.unknown());
                        parameters.push(FnParamSummary {
                            name: pname,
                            ty_label: self.types.label(ty),
                            direction: ParameterDirection::In,
                            has_default: p.default.is_some(),
                        });
                    }
                }
                HirStmt::Skin(sid) => {
                    if let Some(skin) = body.skins().get(sid) {
                        collect_skin_caps(
                            self.universe,
                            owner.file,
                            body,
                            skin.effects,
                            &mut root_caps,
                            &mut part_caps,
                            &mut spreads,
                        );
                    }
                }
                _ => {}
            }
        }
        SkinSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            parameters,
            root_caps,
            part_caps,
            spreads,
        }
    }
}

// Keep the remaining slices in reverse visit order. In particular, skin
// spreads must be discovered in source order across nested rule branches.
fn style_statements(
    body: &BodyHir,
    block: crate::hir::Block,
) -> impl Iterator<Item = HirStmt> + '_ {
    let mut items = body.block(block).unwrap_or_default();
    let mut pending = Vec::new();
    std::iter::from_fn(move || {
        loop {
            let Some((&stmt, rest)) = items.split_first() else {
                items = pending.pop()?;
                continue;
            };
            items = rest;
            match stmt {
                HirStmt::Rule(_) | HirStmt::SkinMatch(_) => {
                    for child in crate::sema::rule_blocks(body, stmt).into_iter().rev() {
                        pending.push(items);
                        items = body.block(child).unwrap_or_default();
                    }
                }
                HirStmt::Control(Control::Scope, child) => {
                    pending.push(items);
                    items = body.block(child).unwrap_or_default();
                }
                _ => return Some(stmt),
            }
        }
    })
}

fn collect_skin_caps(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    block: crate::hir::Block,
    root_caps: &mut u16,
    part_caps: &mut BTreeMap<String, u16>,
    spreads: &mut Vec<OwnerId>,
) {
    for stmt in style_statements(body, block) {
        match stmt {
            HirStmt::Attr(aid) => {
                if let Some(HirAttr::Property(Some(key), expr)) = body.attrs().get(aid)
                    && let Some(prop) = body.text(*key)
                {
                    *root_caps |= property_caps_hir(body, prop, Some(*expr));
                }
            }
            HirStmt::Attach(aid) => {
                *root_caps |= attachment_caps(universe, file, body, aid);
            }
            HirStmt::Control(Control::Part, pblock) => {
                let pstmts = body.block(pblock).unwrap_or_default();
                let pname = pstmts.iter().find_map(|s| match *s {
                    HirStmt::Label(sym) | HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                    _ => None,
                });
                if let Some(pname) = pname {
                    let mut pcaps = 0u16;
                    for ps in pstmts {
                        if let HirStmt::Control(Control::Scope, sblock) = *ps {
                            collect_style_block_caps(universe, file, body, sblock, &mut pcaps);
                        }
                    }
                    *part_caps.entry(pname).or_insert(0) |= pcaps;
                }
            }
            HirStmt::Control(Control::Spread(_), sblock) => {
                for ss in body.block(sblock).unwrap_or_default() {
                    if let HirStmt::Expr(e) = *ss
                        && let Some(name) = body_path_string(body, e)
                        && let Some(sym) = universe.resolve(file, &name)
                        && sym.kind == ItemKind::Skin
                    {
                        spreads.push(sym.owner);
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn collect_keyframes_caps(body: &BodyHir, block: crate::hir::Block, mask: &mut u16) {
    let mut items = body.block(block).unwrap_or_default().iter();
    let mut parents = Vec::new();
    loop {
        let Some(stmt) = items.next() else {
            let Some(rest) = parents.pop() else { break };
            items = rest;
            continue;
        };
        match *stmt {
            HirStmt::Attr(aid) => {
                if let Some(HirAttr::Property(Some(key), expr)) = body.attrs().get(aid)
                    && let Some(prop) = body.text(*key)
                {
                    *mask |= property_caps_hir(body, prop, Some(*expr));
                }
            }
            HirStmt::Control(Control::Scope, sblock)
            | HirStmt::Motion(crate::hir::Motion::Frame, sblock) => {
                parents.push(items);
                items = body.block(sblock).unwrap_or_default().iter();
            }
            _ => {}
        }
    }
}

pub(in crate::sema) fn attachment_caps(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    aid: Handle<crate::hir::Attachment>,
) -> u16 {
    use crate::hir::AttachmentKind;
    use fret_syntax::BuiltinDirective as D;
    let Some(att) = body.attachments().get(aid) else {
        return 0;
    };
    let AttachmentKind::Directive(d) = att.kind else {
        return 0;
    };
    match d {
        D::Material => crate::sema::CAP_COMPOSITE,
        D::Transition => {
            let mut mask = crate::sema::CAP_MOTION;
            for &arg in att.args.get(body.args()).unwrap_or_default() {
                if let HirArg::Named(k, e) = arg
                    && body.text(k) == Some("prop")
                    && let Some(prop) = crate::sema::dot_member_name(body, e)
                {
                    mask |= property_caps_hir(body, prop, None);
                }
            }
            mask
        }
        D::Animation => {
            let mut mask = crate::sema::CAP_MOTION;
            for &arg in att.args.get(body.args()).unwrap_or_default() {
                if let HirArg::Named(k, e) = arg
                    && body.text(k) == Some("frames")
                    && let Some(name) = body_path_string(body, e)
                    && let Some(sym) = universe.resolve(file, &name)
                    && sym.kind == ItemKind::Keyframes
                    && let Some((_, _, kf_body)) = universe.body(sym.owner)
                {
                    collect_keyframes_caps(kf_body, kf_body.root().fields, &mut mask);
                }
            }
            mask
        }
        _ => 0,
    }
}

pub(crate) fn collect_style_block_caps(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    block: crate::hir::Block,
    mask: &mut u16,
) {
    for stmt in style_statements(body, block) {
        match stmt {
            HirStmt::Attr(aid) => {
                if let Some(HirAttr::Property(Some(key), expr)) = body.attrs().get(aid)
                    && let Some(prop) = body.text(*key)
                {
                    *mask |= property_caps_hir(body, prop, Some(*expr));
                }
            }
            HirStmt::Attach(aid) => {
                *mask |= attachment_caps(universe, file, body, aid);
            }
            _ => {}
        }
    }
}
