//! Resource inputs are immutable package snapshots. No provider is retained during emission.
use super::*;
use crate::typecheck::{
    i18n::{MessageGroup, parse_catalog},
    resources::{Asset, AssetData, Font, Resources, asset_kind, asset_size, font_metrics},
};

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
        for &pkg in packages {
            let spec = i.specs.get(&pkg).ok_or(INVALID)?;
            let m = spec.manifest.as_ref().ok_or(INVALID)?;
            let mut insert = |path: &str, kind: u8| -> Result<u32> {
                let bytes = spec.resources.get(path).ok_or(INVALID)?;
                let digest = crate::blake3_128(bytes);
                let next = count(out.assets.len())?;
                let id = *digests.entry((kind, digest)).or_insert(next);
                if id == next {
                    let decoded_bytes =
                        asset_size(path, kind, bytes, profile.max_texture_dimension)
                            .ok_or(INVALID)?;
                    out.assets.push(Asset {
                        kind,
                        path: path.to_owned(),
                        data: AssetData::Encoded(bytes.to_vec()),
                        digest,
                        decoded_bytes,
                    });
                }
                self.assets.insert((pkg, path.into()), id);
                self.asset_entries.insert((pkg, path.into(), kind), id);
                Ok(id)
            };
            // `spec.resources` already holds all glob-expanded asset_includes, fonts, cursors, and i18n.
            for path in spec.resources.keys() {
                if let Some(kind) = asset_kind(path)
                    && !m.font_families.values().any(|f| f.files.contains(path))
                    && !m.cursors.values().any(|c| c.file == *path)
                {
                    insert(path, kind)?;
                }
            }
            for c in m.cursors.values() {
                insert(&c.file, 5)?;
            }
            for (family, f) in &m.font_families {
                let assets = f
                    .files
                    .iter()
                    .map(|p| insert(p, 4))
                    .collect::<Result<Vec<_>>>()?;
                let metrics = f
                    .files
                    .first()
                    .and_then(|p| font_metrics(spec.resources.get(p)?))
                    .ok_or(INVALID)?;
                self.fonts
                    .insert((pkg, family.clone()), count(out.fonts.len())?);
                out.fonts.push(Font {
                    family: family.clone(),
                    assets,
                    fallbacks: f.fallback.clone(),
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
                let mut group = MessageGroup::new(pkg.raw() as usize, key, locale.into(), message);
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
        Ok(out)
    }

    /// Prune unreferenced dependency assets after DAG emission and remap all surviving asset IDs
    /// (matching `checked.resources.project`).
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
                .flat_map(|f| f.assets.iter().copied()),
        );
        retained.extend(token_assets.iter().copied());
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
            font.assets.retain_mut(|id| {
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
