//! Byte-wise ABI v1 encoding. All offsets, ids, and counts are checked before publication.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod admission;
pub(crate) mod catalog;
pub(crate) mod container;
pub(crate) mod dag;
pub(crate) mod host_bus;
pub(crate) mod pools;

use std::collections::BTreeMap;

use fret_loader::*;

use container::Section;
use dag::{Constant, EncodedDags};

const CAPACITY: LoadError = LoadError::QuotaExceededFailClosed;
const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;

#[derive(Default)]
pub(crate) struct Strings {
    ids: BTreeMap<String, u32>,
    values: Vec<String>,
}

impl Strings {
    pub(crate) fn id(&mut self, value: &str) -> Result<u32, LoadError> {
        if let Some(id) = self.ids.get(value) {
            return Ok(*id);
        }
        let id = count(self.values.len())?;
        self.values.push(value.to_owned());
        self.ids.insert(value.to_owned(), id);
        Ok(id)
    }

    pub(crate) fn get(&self, id: u32) -> Option<&str> {
        self.values.get(id as usize).map(String::as_str)
    }

    fn encode_id(&mut self, value: &str, bytes: &mut Vec<u8>) -> Result<(), LoadError> {
        bytes.extend_from_slice(&self.id(value)?.to_le_bytes());
        Ok(())
    }
}

fn count(value: usize) -> Result<u32, LoadError> {
    u32::try_from(value).map_err(|_| CAPACITY)
}

pub(crate) fn near_mod_quotas(
    admission: &StaticAdmissionSummary,
    bundle_bytes: usize,
    archive_bytes: usize,
) -> Vec<&'static str> {
    let profile = MountProfile::default();
    [
        (
            "bundle bytes",
            bundle_bytes as f64,
            f64::from(profile.max_mod_bundle_bytes),
        ),
        (
            "archive bytes",
            archive_bytes as f64,
            profile.max_mod_pak_bytes as f64,
        ),
        (
            "offscreen layers",
            f64::from(admission.offscreen_layers),
            f64::from(profile.max_mod_offscreen_layers),
        ),
        (
            "blur radius",
            f64::from(admission.max_blur_radius_dp),
            f64::from(profile.max_mod_blur_radius_dp),
        ),
        (
            "dynamic ink slots",
            f64::from(admission.dynamic_ink_slots),
            f64::from(profile.max_mod_dynamic_ink_slots),
        ),
        (
            "dynamic gradient slots",
            f64::from(admission.dynamic_gradient_slots),
            f64::from(profile.max_mod_dynamic_gradient_slots),
        ),
        (
            "dynamic clamp/calc slots",
            f64::from(admission.dynamic_clamp_calc_slots),
            f64::from(profile.max_mod_dynamic_clamp_calc_slots),
        ),
        (
            "concurrent motion tracks",
            f64::from(admission.concurrent_anim_tracks),
            f64::from(profile.max_mod_total_anim_tracks),
        ),
        (
            "font atlas bytes",
            f64::from(admission.font_atlas_bytes),
            f64::from(profile.max_mod_font_atlas_bytes),
        ),
        (
            "texture atlas bytes",
            f64::from(admission.texture_atlas_bytes),
            f64::from(profile.max_mod_texture_atlas_bytes),
        ),
    ]
    .into_iter()
    .filter_map(|(name, used, limit)| (used * 5.0 > limit * 4.0).then_some(name))
    .collect()
}

pub(crate) fn encode_strings(
    mut pool: Strings,
    locales: &std::collections::BTreeSet<String>,
    dags: &EncodedDags,
) -> Result<Section, LoadError> {
    let locales = locales
        .iter()
        .map(|s| pool.id(s))
        .collect::<Result<Vec<_>, _>>()?;
    let mut constants = Vec::new();
    for constant in &dags.constants {
        constants.extend_from_slice(&constant.ty.to_le_bytes());
        match &constant.value {
            Constant::Bits(bits) => {
                constants.extend_from_slice(&[0; 6]);
                constants.extend_from_slice(&bits.to_le_bytes());
                constants.extend_from_slice(&[0; 8]);
            }
            Constant::String(value) => {
                constants.extend_from_slice(&[1, 0, 0, 0, 0, 0]);
                constants.extend_from_slice(&pool.id(value)?.to_le_bytes());
                constants.extend_from_slice(&[0; 12]);
            }
            Constant::Color(rgba) => {
                constants.extend_from_slice(&[2, 0, 0, 0, 0, 0]);
                for lane in rgba {
                    constants.extend_from_slice(&lane.to_le_bytes());
                }
            }
            Constant::Asset { .. } => return Err(LoadError::InvalidExprDagTopology),
        }
    }
    let mut index = Vec::new();
    let mut text = Vec::new();
    for value in &pool.values {
        index.extend_from_slice(&count(text.len())?.to_le_bytes());
        index.extend_from_slice(&count(value.len())?.to_le_bytes());
        text.extend_from_slice(value.as_bytes());
    }
    let mut sources = Vec::new();
    let mut directory = Vec::new();
    for source in &dags.sources {
        directory.extend_from_slice(&count(sources.len() / 8)?.to_le_bytes());
        directory.extend_from_slice(&count(source.len())?.to_le_bytes());
        for source in source {
            sources.extend_from_slice(&[source.opcode, 0]);
            sources.extend_from_slice(&source.a.to_le_bytes());
            sources.extend_from_slice(&source.b.to_le_bytes());
            sources.extend_from_slice(&source.ty.to_le_bytes());
        }
    }
    let strings = count(pool.values.len())?;
    let mut bytes = Vec::new();
    for field in [
        strings,
        count(text.len())?,
        count(locales.len())?,
        count(dags.constants.len())?,
        count(dags.sources.len())?,
        count(sources.len() / 8)?,
        0,
        0,
    ] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    bytes.extend(index);
    bytes.extend(text);
    for locale in locales {
        bytes.extend_from_slice(&locale.to_le_bytes());
    }
    bytes.extend(constants);
    bytes.extend(directory);
    bytes.extend(sources);
    Ok(Section {
        kind: SectionKind::StringAndSymPool,
        count: strings,
        bytes,
    })
}
