//! Resource inputs are immutable package snapshots. No provider is retained during emission.
use super::*;
use crate::model::{
    i18n::{MessageGroup, parse_catalog},
    resources::{
        Asset, AssetData, Font, Resources, asset_kind, asset_size, font_asset_size_at,
        font_metrics_at,
    },
};

fn hash_resource_asset(bytes: &[u8]) -> [u8; 16] {
    #[cfg(test)]
    crate::RESOURCE_ASSET_HASHES.with(|count| count.set(count.get() + 1));
    crate::blake3_128(bytes)
}

fn asset_constant_id(expr: &Expr) -> Option<u32> {
    if !matches!(
        expr.ty & !NULLABLE_TYPE_BIT,
        TY_ASSET_ICON_ID
            | TY_ASSET_IMAGE_ID
            | TY_ASSET_CUE_ID
            | TY_ASSET_FONT_ID
            | TY_ASSET_CURSOR_ID
    ) {
        return None;
    }
    match expr.kind {
        E::Constant(Constant::Bits(bits)) => u32::try_from(bits).ok(),
        E::Constant(Constant::Asset { id, .. }) => Some(id),
        _ => None,
    }
}

impl Image {
    pub(super) fn resources(
        &mut self,
        i: &Inputs,
        packages: &BTreeSet<PackageId>,
        profile: &MountProfile,
    ) -> Result<Resources> {
        let mut out = Resources::default();
        out.locales.insert(String::new());
        let mut digests = BTreeMap::new();
        for &pkg in i.package_order.iter().filter(|pkg| packages.contains(pkg)) {
            let spec = i.specs.get(&pkg).ok_or(INVALID)?;
            let m = spec.manifest.as_ref().ok_or(INVALID)?;
            let mut insert = |path: &str, kind: u8, face_index: Option<u32>| -> Result<u32> {
                if let Some(&existing_id) = self.asset_entries.get(&(pkg, path.to_owned(), kind)) {
                    if let Some(idx) = face_index {
                        let bytes = spec.resources.get(path).ok_or(INVALID)?;
                        font_metrics_at(bytes, idx).ok_or(INVALID)?;
                    }
                    self.assets.entry((pkg, path.into())).or_insert(existing_id);
                    return Ok(existing_id);
                }
                let bytes = spec.resources.get(path).ok_or(INVALID)?;
                let digest = hash_resource_asset(bytes);
                let next = count(out.assets.len())?;
                let id = *digests.entry((kind, digest)).or_insert(next);
                if id == next {
                    let decoded_bytes = match face_index {
                        Some(idx) if kind == 4 => font_asset_size_at(bytes, idx).ok_or(INVALID)?,
                        _ => asset_size(path, kind, bytes, profile.max_texture_dimension)
                            .ok_or(INVALID)?,
                    };
                    out.assets.push(Asset {
                        kind,
                        path: path.to_owned(),
                        data: AssetData::Encoded(bytes.to_vec()),
                        digest,
                        decoded_bytes,
                    });
                } else if let Some(idx) = face_index {
                    font_metrics_at(bytes, idx).ok_or(INVALID)?;
                }
                self.assets.insert((pkg, path.into()), id);
                self.asset_entries.insert((pkg, path.into(), kind), id);
                Ok(id)
            };
            // `spec.resources` already holds all glob-expanded asset_includes, fonts, cursors, and i18n.
            for path in spec.resources.keys() {
                if let Some(kind) = asset_kind(path)
                    && !m.font_families.values().any(|f| f.contains_file(path))
                    && !m.cursors.values().any(|c| c.file == *path)
                {
                    insert(path, kind, None)?;
                }
            }
            for c in m.cursors.values() {
                insert(&c.file, 5, None)?;
            }
            for (family, f) in &m.font_families {
                let faces = f
                    .file_entries()
                    .map(|(p, face_index)| Ok((insert(p, 4, Some(face_index))?, face_index)))
                    .collect::<Result<Vec<_>>>()?;
                let metrics = f
                    .file_entries()
                    .next()
                    .and_then(|(p, face_index)| font_metrics_at(spec.resources.get(p)?, face_index))
                    .ok_or(INVALID)?;
                self.fonts
                    .insert((pkg, family.clone()), count(out.fonts.len())?);
                out.fonts.push(Font {
                    family: family.clone(),
                    faces,
                    fallbacks: f.fallback().to_vec(),
                    metrics,
                });
            }
            out.locales.extend(m.font_lang_overrides.keys().cloned());
            let Some(c) = &m.i18n else { continue };
            let read = |path: &str| {
                let text = std::str::from_utf8(spec.resources.get(path).ok_or(INVALID)?)
                    .map_err(|_| INVALID)?;
                parse_catalog(path, text).map_err(|_| INVALID)
            };
            let (dir, name) = c.canonical.rsplit_once('/').unwrap_or(("", &c.canonical));
            let locale = name.strip_suffix(".ftl").unwrap_or(name);
            out.locales.insert(locale.into());
            let start = out.messages.len();
            for (key, message) in read(&c.canonical)? {
                self.messages
                    .insert((pkg, key.clone()), short(out.messages.len())?);
                let mut group = MessageGroup::new(key, locale.into(), message);
                group.domain = Some(m.name.clone());
                out.messages.push(group);
            }
            for tag in c.locales.iter().filter(|t| t.as_str() != locale) {
                out.locales.insert(tag.clone());
                let path = if dir.is_empty() {
                    format!("{tag}.ftl")
                } else {
                    format!("{dir}/{tag}.ftl")
                };
                let mut translation = read(&path)?;
                for group in out.messages.get_mut(start..).ok_or(INVALID)? {
                    let msg = translation.remove(&group.key).ok_or(INVALID)?;
                    if !group.canonical.same_signature(&msg) {
                        return Err(INVALID);
                    }
                    group.translations.insert(tag.clone(), msg);
                }
                if !translation.is_empty() {
                    return Err(INVALID);
                }
            }
        }
        for (pkg, raw, asset) in &i.extra_assets {
            if !packages.contains(pkg) {
                continue;
            }
            let next = count(out.assets.len())?;
            let id = *digests.entry((asset.kind, asset.digest)).or_insert(next);
            if id == next {
                out.assets.push(Asset {
                    kind: asset.kind,
                    path: asset.path.clone(),
                    digest: asset.digest,
                    decoded_bytes: asset.decoded_bytes,
                    data: match &asset.data {
                        AssetData::Encoded(bytes) => AssetData::Encoded(bytes.clone()),
                        AssetData::AtlasReference { byte_len } => AssetData::AtlasReference {
                            byte_len: *byte_len,
                        },
                    },
                });
            }
            self.assets.insert((*pkg, raw.clone()), id);
            self.asset_entries
                .insert((*pkg, asset.path.clone(), asset.kind), id);
        }
        for ((pkg, raw, kind), path) in &i.asset_paths {
            if let Some(&id) = self.asset_entries.get(&(*pkg, path.clone(), *kind)) {
                self.assets.insert((*pkg, raw.clone()), id);
            }
        }
        Ok(out)
    }

    /// Prune unreferenced dependency assets after DAG emission and remap all surviving asset IDs.
    pub(super) fn prune_resources(
        &mut self,
        i: &Inputs,
        root: PackageId,
        resources: &mut Resources,
        token_assets: &BTreeSet<u32>,
    ) {
        let mut retained: BTreeSet<u32> = self
            .asset_entries
            .iter()
            .filter_map(|((pkg, path, kind), &id)| {
                let manifest = i.specs.get(pkg)?.manifest.as_ref()?;
                (*pkg == root || matches!(kind, 4 | 5) || manifest.asset_includes.contains(path))
                    .then_some(id)
            })
            .collect();
        retained.extend(
            resources
                .fonts
                .iter()
                .flat_map(|f| f.faces.iter().map(|&(id, _)| id)),
        );
        retained.extend(token_assets.iter().copied());
        self.attachments.patch_assets(|id| {
            retained.insert(id);
            id
        });
        for dag in &self.dags {
            for expr in dag.root.preorder() {
                if let Some(id) = asset_constant_id(expr) {
                    retained.insert(id);
                }
            }
        }
        if retained.len() == resources.assets.len() {
            return;
        }
        let relocated: BTreeMap<u32, u32> = retained.into_iter().zip(0u32..).collect();
        self.attachments
            .patch_assets(|id| relocated.get(&id).copied().unwrap_or(id));
        let mut idx = 0u32..;
        resources
            .assets
            .retain(|_| idx.next().is_some_and(|id| relocated.contains_key(&id)));
        self.assets.retain(|_, id| {
            if let Some(&new) = relocated.get(id) {
                *id = new;
                true
            } else {
                false
            }
        });
        self.asset_entries.retain(|_, id| {
            if let Some(&new) = relocated.get(id) {
                *id = new;
                true
            } else {
                false
            }
        });
        for font in &mut resources.fonts {
            font.faces.retain_mut(|(id, _)| {
                if let Some(&new) = relocated.get(id) {
                    *id = new;
                    true
                } else {
                    false
                }
            });
        }
        for dag in &mut self.dags {
            dag.root.visit_mut(&mut |expr| {
                if let Some(id) = asset_constant_id(expr)
                    && let Some(&new) = relocated.get(&id)
                {
                    expr.kind = E::Constant(Constant::Bits(u64::from(new)));
                }
            });
        }
    }
}

use crate::{
    ManifestUsageReport, PackageFs,
    model::resources::{AssetFiles, asset_glob_matches, atlas, join_path, rgba_bytes},
    normalize_contained_path,
};

// Source references need not be covered by a manifest glob. Resolve them while
// the injected provider is available, retaining only validated resource data.
pub(crate) fn source_assets(
    inputs: &Inputs,
    fs: Option<&dyn PackageFs>,
    files: &BTreeSet<crate::query::FileId>,
    usage: &mut BTreeMap<PackageId, ManifestUsageReport>,
    diagnostics: &mut Vec<CompilerDiagnostic>,
    resolved_paths: &mut BTreeMap<(PackageId, String, u8), String>,
) -> Vec<(PackageId, String, Asset)> {
    let universe = inputs.universe();
    let mut resolver = HirResolver::new(&universe);
    let mut extra = Vec::new();
    for (pkg, spec) in inputs.ordered_specs() {
        let Some(m) = &spec.manifest else { continue };
        if !spec.files.keys().any(|file| files.contains(file)) {
            continue;
        }
        let report = usage.entry(pkg).or_default();
        let mut references = Vec::new();
        let mut seen = BTreeSet::new();
        let mut catalogs = BTreeMap::new();
        let fonts: BTreeSet<&str> = m
            .font_families
            .values()
            .flat_map(crate::FontFamilySpec::file_paths)
            .collect();
        let font_faces: BTreeSet<_> = m
            .font_families
            .values()
            .flat_map(crate::FontFamilySpec::file_entries)
            .collect();
        for (path, face_index) in font_faces {
            if spec
                .resources
                .get(path)
                .and_then(|bytes| font_metrics_at(bytes, face_index))
                .is_none()
            {
                let message = if face_index == 0 {
                    format!("missing or invalid font file `{path}`")
                } else {
                    format!("missing or invalid font face index {face_index} in font file `{path}`")
                };
                diagnostics.push(CompilerDiagnostic::error(
                    "E606",
                    join_path(&spec.root, path),
                    None,
                    message,
                ));
            }
        }
        for cursor in m.cursors.values() {
            if !spec.resources.contains_key(&cursor.file) {
                diagnostics.push(CompilerDiagnostic::error(
                    "E606",
                    join_path(&spec.root, &cursor.file),
                    None,
                    format!("missing cursor file `{}`", cursor.file),
                ));
            }
        }
        if let Some(c) = &m.i18n {
            let dir = c.canonical.rsplit_once('/').map_or("", |(dir, _)| dir);
            for path in std::iter::once(c.canonical.clone()).chain(
                c.locales
                    .iter()
                    .map(|locale| join_path(dir, &format!("{locale}.ftl"))),
            ) {
                let full = join_path(&spec.root, &path);
                let Some(text) = spec
                    .resources
                    .get(&path)
                    .and_then(|b| std::str::from_utf8(b).ok())
                else {
                    diagnostics.push(CompilerDiagnostic::error(
                        "E606",
                        full,
                        None,
                        "missing locale catalog",
                    ));
                    continue;
                };
                match parse_catalog(&full, text) {
                    Ok(messages) if path == c.canonical => catalogs = messages,
                    Ok(messages) => {
                        if messages.len() != catalogs.len()
                            || messages.iter().any(|(k, v)| {
                                catalogs.get(k).is_none_or(|msg| !msg.same_signature(v))
                            })
                        {
                            diagnostics.push(CompilerDiagnostic::error(
                                "E607",
                                full,
                                None,
                                "inconsistent locale message keys or signatures",
                            ));
                        }
                    }
                    Err(errors) => diagnostics.extend(errors),
                }
            }
        }
        for (path, bytes) in &spec.resources {
            if !fonts.contains(path.as_str())
                && let Some(kind) = asset_kind(path)
                && asset_size(
                    path,
                    kind,
                    bytes,
                    inputs.mount_profile.max_texture_dimension,
                )
                .is_none()
            {
                diagnostics.push(CompilerDiagnostic::error(
                    "E606",
                    join_path(&spec.root, path),
                    None,
                    format!("invalid or oversized asset `{path}`"),
                ));
            }
        }
        let mut emitted: Vec<_> = spec
            .files
            .iter()
            .filter(|(file, _)| files.contains(file))
            .collect();
        emitted.sort_unstable_by_key(|(_, path)| *path);
        for (&file, path) in emitted {
            let Some(snap) = inputs.snapshots.get(&file) else {
                continue;
            };
            for (item, header) in snap.items().items().iter() {
                let Some(body) = snap.hir().body(item) else {
                    continue;
                };
                let owner = OwnerId::new(file, header.key);
                let typed = inputs.typed.get(&owner);
                let mut targets = BTreeMap::new();
                let mut invalid_sources = BTreeSet::new();
                for &stmt in body.stmts() {
                    if let HirStmt::Motion(Motion::Cue, block) = stmt {
                        for &s in body.block(block).unwrap_or_default() {
                            if let HirStmt::Argument(a) = s
                                && let Some(&HirArg::Value(e)) = body.args().get(a.index())
                            {
                                for branch in sema::expr::branches(body, e) {
                                    targets.insert(branch, 3);
                                }
                            }
                        }
                    }
                }
                for node in body.nodes().values() {
                    let Some(block) = sema::component::node_actuals_block(body, node) else {
                        continue;
                    };
                    let tag = sema::nominal_name(body, node.tag).unwrap_or_default();
                    if tag.starts_with(char::is_uppercase) {
                        continue;
                    }
                    for &stmt in body.block(block).unwrap_or_default() {
                        let HirStmt::Attr(a) = stmt else { continue };
                        match body.attrs().get(a).copied() {
                            Some(HirAttr::Property(key, e)) => {
                                let name = key.and_then(|k| body.text(k)).unwrap_or(&tag);
                                match name {
                                    "src"
                                        if !matches!(
                                            tag.as_str(),
                                            "image" | "icon" | "sprite" | "nine_slice"
                                        ) =>
                                    {
                                        // An invalid container property already has a name diagnostic.
                                        // Its contextual type alone does not establish an asset reference.
                                        invalid_sources.insert(sema::unwrap_group(body, e));
                                    }
                                    "image" | "texture" | "fallback_texture" | "src" => {
                                        let kind = if tag == "icon" { 1 } else { 2 };
                                        let is_dynamic_string = kind == 2
                                            && typed
                                                .and_then(|typed| {
                                                    let ty = typed.expr_type(e)?;
                                                    let base = typed.types.strip_option(ty);
                                                    Some(
                                                        typed.types.as_primitive(base)
                                                            == Some(
                                                                sema::types::PrimitiveType::String,
                                                            ),
                                                    )
                                                })
                                                .unwrap_or(false);
                                        if !is_dynamic_string {
                                            for branch in sema::expr::branches(body, e) {
                                                targets.insert(branch, kind);
                                            }
                                        }
                                    }
                                    "icon" => {
                                        for branch in sema::expr::branches(body, e) {
                                            targets.insert(branch, 1);
                                        }
                                    }
                                    "cue_asset" => {
                                        for branch in sema::expr::branches(body, e) {
                                            targets.insert(branch, 3);
                                        }
                                    }
                                    _ => (),
                                }
                            }
                            Some(HirAttr::Binding(k, BindOp::Writable | BindOp::Forward, _))
                                if matches!(body.text(k), Some("texture" | "fallback_texture")) =>
                            {
                                let prop = body.text(k).unwrap_or_default();
                                diagnostics.push(CompilerDiagnostic::error(
                                    "E407",
                                    path.clone(),
                                    sema::checked_span(snap, owner, a),
                                    format!("{prop} is a read-only property"),
                                ));
                            }
                            _ => (),
                        }
                    }
                }
                for &attr in body.attrs().values() {
                    let HirAttr::Property(Some(k), expr) = attr else {
                        continue;
                    };
                    match body.text(k) {
                        Some("bg_image") => {
                            for branch in sema::expr::branches(body, expr) {
                                let Some(HirExpr::Record(args)) = body.exprs().get(branch) else {
                                    continue;
                                };
                                for &arg in args.get(body.args()).unwrap_or_default() {
                                    if let HirArg::Named(k, e) = arg
                                        && body.text(k) == Some("src")
                                    {
                                        for src_branch in sema::expr::branches(body, e) {
                                            targets.insert(src_branch, 2);
                                        }
                                    }
                                }
                            }
                        }
                        Some("cursor") => {
                            for branch in sema::expr::branches(body, expr) {
                                if let Some(HirExpr::Call { callee, .. }) = body.exprs().get(branch)
                                    && sema::body_path_string(body, *callee).as_deref()
                                        == Some("asset")
                                {
                                    targets.insert(branch, 5);
                                }
                            }
                        }
                        _ => (),
                    }
                }
                for (id, expr) in body.exprs().iter() {
                    let span = sema::checked_span(snap, owner, id);
                    let mut error = |code, msg: &str| {
                        diagnostics.push(CompilerDiagnostic::error(code, path.clone(), span, msg))
                    };
                    match *expr {
                        HirExpr::Call { callee, args } => {
                            let args = args.get(body.args()).unwrap_or_default();
                            match sema::body_path_string(body, callee).as_deref() {
                                Some("asset") => {
                                    if let [HirArg::Value(e)] = args {
                                        let kind = targets
                                            .get(&id)
                                            .copied()
                                            .or_else(|| {
                                                asset_type(&typed?.types, typed?.expr_type(id)?)
                                            })
                                            .or_else(|| literal_asset_kind(body, *e))
                                            .unwrap_or(2);
                                        for branch in sema::expr::branches(body, *e) {
                                            targets.insert(branch, kind);
                                        }
                                    } else {
                                        error(
                                            "E205",
                                            "asset requires exactly one positional argument",
                                        );
                                    }
                                }
                                Some("t") => {
                                    if let Some(HirArg::Value(e)) = args.first()
                                        && let Some(key) = resolver
                                            .eval_const_expr(
                                                owner,
                                                body,
                                                *e,
                                                &BTreeMap::new(),
                                                None,
                                            )
                                            .and_then(V::into_string)
                                    {
                                        let Some(message) = catalogs.get(&key) else {
                                            error("E607", "unknown canonical message key");
                                            continue;
                                        };
                                        let mut names = BTreeSet::new();
                                        for arg in args {
                                            if let HirArg::Named(_, e) = *arg
                                                && let Some(fields) = typed
                                                    .and_then(|t| t.message_fields.get(&e.index()))
                                            {
                                                names.extend(fields.iter().cloned());
                                            }
                                            if let HirArg::Named(_, e) = *arg
                                                && let Some(HirExpr::Record(fields)) =
                                                    body.exprs().get(e)
                                            {
                                                for &field in
                                                    fields.get(body.args()).unwrap_or_default()
                                                {
                                                    if let HirArg::Named(k, _) = field {
                                                        names.insert(
                                                            body.text(k)
                                                                .unwrap_or_default()
                                                                .to_owned(),
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        if names != message.variables && message.inline.is_empty() {
                                            error(
                                                "E607",
                                                "message arguments differ from the canonical signature",
                                            );
                                        }
                                    }
                                }
                                _ => (),
                            }
                        }
                        HirExpr::Literal(Literal::Str(_) | Literal::RawStr(_)) => {
                            if !invalid_sources.contains(&id)
                                && let Some(t) = typed
                                && let Some(kind) =
                                    t.expr_type(id).and_then(|id| asset_type(&t.types, id))
                            {
                                targets.entry(id).or_insert(kind);
                            }
                        }
                        _ => (),
                    }
                }
                for (e, kind) in targets {
                    for branch in sema::expr::branches(body, e) {
                        if let Some(HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) =
                            body.exprs().get(branch)
                            && let Some(raw) = body.text(*k).and_then(sema::decode_literal_string)
                            && seen.insert((raw.clone(), kind))
                        {
                            references.push((raw, kind));
                        }
                    }
                }
            }
            if let Some(table) = inputs.tables.get(&file) {
                for slot in table
                    .tokens
                    .values()
                    .flat_map(|schema| schema.slots.values())
                {
                    if let (Some(kind), Some(V::String(raw))) =
                        (asset_type(&table.types, slot.ty), &slot.value)
                        && seen.insert((raw.clone(), kind))
                    {
                        references.push((raw.clone(), kind));
                    }
                }
                for theme in table.themes.values() {
                    let Some(schema_owner) = theme.schema_owner else {
                        continue;
                    };
                    let Some(schema_table) = inputs.tables.get(&schema_owner.file) else {
                        continue;
                    };
                    let Some(schema) = schema_table.tokens.get(&schema_owner) else {
                        continue;
                    };
                    for (slot_name, value) in &theme.values {
                        if let Some(slot) = schema.slots.get(slot_name)
                            && let (Some(kind), V::String(raw)) =
                                (asset_type(&schema_table.types, slot.ty), value)
                            && seen.insert((raw.clone(), kind))
                        {
                            references.push((raw.clone(), kind));
                        }
                    }
                }
                for c in table.consts.values() {
                    if let (Some(kind), Some(V::String(raw))) =
                        (asset_type(&table.types, c.ty), &c.value)
                        && seen.insert((raw.clone(), kind))
                    {
                        references.push((raw.clone(), kind));
                    }
                }
            }
        }
        for family in &report.used_font_families {
            if !m.font_families.contains_key(family) {
                diagnostics.push(CompilerDiagnostic::error(
                    "E605",
                    join_path(&spec.root, "fret.toml"),
                    None,
                    format!("undeclared font family {family}"),
                ));
            }
        }
        let Some(fs) = fs else { continue };
        let mut atlas_cache = BTreeMap::new();
        let mut index = None;
        for (raw, kind) in references {
            let invalid = || {
                CompilerDiagnostic::error(
                    "E604",
                    join_path(&spec.root, "fret.toml"),
                    None,
                    format!("asset {raw} escapes the package"),
                )
            };
            let Ok(normalized) = normalize_contained_path(fs, &spec.root, "", &raw) else {
                diagnostics.push(invalid());
                continue;
            };
            let path = if m.asset_includes.is_empty() {
                normalized
            } else {
                index
                    .get_or_insert_with(|| AssetFiles::collect(fs, &spec.root, &m.asset_includes))
                    .resolve(&m.asset_includes, &normalized)
                    .unwrap_or(normalized)
            };
            if path.contains(char::from(0))
                || normalize_contained_path(fs, &spec.root, "", &path).is_err()
                || atlas::sub_uri(&path)
                    .is_some_and(|(d, _)| normalize_contained_path(fs, &spec.root, "", d).is_err())
            {
                diagnostics.push(invalid());
                continue;
            }
            resolved_paths.insert((pkg, raw.clone(), kind), path.clone());
            report.used_asset_globs.extend(
                m.asset_includes
                    .iter()
                    .filter(|g| asset_glob_matches(g, &path))
                    .cloned(),
            );
            if spec.resources.contains_key(&path)
                && (asset_kind(&path) == Some(kind)
                    || (kind == 5 && m.cursors.values().any(|c| c.file == path)))
                && atlas::sub_uri(&path).is_none()
            {
                continue;
            }
            let full = join_path(&spec.root, &path);
            let mut load = || -> std::result::Result<Asset, &'static str> {
                let max = inputs.mount_profile.max_texture_dimension;
                if let Some((descriptor, sprite)) = atlas::sub_uri(&path) {
                    if kind != 2 {
                        return Err("atlas sprite must be used as an image asset");
                    }
                    let host = fs.asset_image_extent(&full);
                    if host.is_none()
                        && let Some(bytes) = fs.read_bytes(&full)
                    {
                        return encoded(&path, kind, bytes, max);
                    }
                    let atlas = atlas_cache.entry(descriptor.to_owned()).or_insert_with(|| {
                        fs.read_bytes(&join_path(&spec.root, descriptor))
                            .and_then(atlas::Atlas::new)
                    });
                    let extent = match host {
                        Some(v) => v,
                        None => atlas
                            .as_mut()
                            .ok_or("missing or invalid atlas for sprite")?
                            .sprite(sprite)?,
                    };
                    let decoded_bytes =
                        rgba_bytes(extent, max).ok_or("invalid or oversized atlas sprite")?;
                    let reference =
                        atlas::reference(m, &path, extent, atlas.as_ref().map(|a| a.digest));
                    let byte_len =
                        u32::try_from(reference.len()).map_err(|_| "atlas reference too long")?;
                    return Ok(Asset {
                        path: path.clone(),
                        kind,
                        decoded_bytes,
                        digest: crate::blake3_128(&reference),
                        data: AssetData::AtlasReference { byte_len },
                    });
                }
                encoded(
                    &path,
                    kind,
                    fs.read_bytes(&full).ok_or("missing asset")?,
                    max,
                )
            };
            match load() {
                Ok(asset) => extra.push((pkg, raw, asset)),
                Err(reason) => diagnostics.push(CompilerDiagnostic::error(
                    "E606",
                    full,
                    None,
                    format!("{reason} {path}"),
                )),
            }
        }
    }
    extra
}
pub(super) fn literal_asset_kind(body: &BodyHir, e: ExprId) -> Option<u8> {
    let HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k)) =
        body.exprs().get(sema::unwrap_group(body, e))?
    else {
        return None;
    };
    asset_kind(&sema::decode_literal_string(body.text(*k)?)?)
}

pub(super) fn asset_type(arena: &sema::TypeArena, id: sema::TypeId) -> Option<u8> {
    use sema::types::PrimitiveType::*;
    Some(match arena.as_primitive(arena.strip_option(id))? {
        AssetIcon => 1,
        AssetImage => 2,
        AssetCue => 3,
        AssetFont => 4,
        AssetCursor => 5,
        _ => return None,
    })
}
fn encoded(
    path: &str,
    kind: u8,
    bytes: Vec<u8>,
    max: u32,
) -> std::result::Result<Asset, &'static str> {
    let decoded_bytes = asset_size(path, kind, &bytes, max).ok_or("invalid or oversized asset")?;
    if decoded_bytes == 0 && atlas::sub_uri(path).is_some() {
        return Err("atlas sprite requires a raster image");
    }
    Ok(Asset {
        path: path.to_owned(),
        kind,
        digest: crate::blake3_128(&bytes),
        data: AssetData::Encoded(bytes),
        decoded_bytes,
    })
}
