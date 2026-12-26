//! Resource inputs are immutable package snapshots. No provider is retained during emission.
use super::*;
use crate::typecheck::{
    i18n::{MessageGroup, parse_catalog},
    resources::{Asset, AssetData, Font, Resources, asset_kind, asset_size, font_metrics},
};
impl Image {
    pub(super) fn resources(
        &mut self,
        i: &Inputs,
        root: PackageId,
        packages: &BTreeSet<PackageId>,
        profile: &MountProfile,
    ) -> Result<Resources> {
        let mut out = Resources::default();
        out.locales.insert(String::new());
        let mut digests = BTreeMap::new();
        for &pkg in packages {
            let spec = &i.specs[&pkg];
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
                Ok(id)
            };
            let token_paths: BTreeSet<_> = i.libraries[&pkg]
                .tokens
                .values()
                .flat_map(|schema| schema.slots.values())
                .filter_map(|s| match &s.value {
                    Some(V::String(p)) => Some(p.as_str()),
                    _ => None,
                })
                .collect();
            for path in spec.resources.keys() {
                if let Some(kind) = asset_kind(path)
                    && !m.font_families.values().any(|f| f.files.contains(path))
                    && (root == pkg
                        || m.asset_includes.contains(path)
                        || kind == 1 && token_paths.contains(path.as_str()))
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
                for group in &mut out.messages[start..] {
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
}
