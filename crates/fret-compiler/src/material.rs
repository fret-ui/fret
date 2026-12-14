//! Source-side reflection for custom shader references.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Wire signature of a material in `HostBusBindings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MaterialAbi {
    /// Canonical parameter type graph hash, or zero for a parameterless material.
    pub param_schema_hash: u64,
    /// Size of the canonical host ABI parameter struct, including alignment padding.
    pub byte_size: u32,
}

impl From<fret_loader::MaterialParamLayout> for MaterialAbi {
    fn from(layout: fret_loader::MaterialParamLayout) -> Self {
        Self {
            param_schema_hash: layout.param_schema_hash,
            byte_size: layout.byte_size,
        }
    }
}

/// One host material name and its resolved parameter signature in a linked package.
/// Libraries reflect generic declaration sites with concrete signatures. Sites
/// whose parameter types depend on a type argument are reflected at specialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MaterialShaderRef {
    /// Exact, case-sensitive key used to look up the host registration.
    pub name: String,
    /// Canonical parameter type graph hash, or zero for a parameterless material.
    pub param_schema_hash: u64,
    /// Size of the canonical host ABI parameter struct, including alignment padding.
    pub byte_size: u32,
    /// Fields in lexical name order, empty for a parameterless material.
    pub params: Vec<MaterialShaderParam>,
    /// Unique directive sites, in compiler input path and byte offset order.
    pub sites: BTreeSet<MaterialShaderSite>,
}

/// One field in the record supplied to `@material`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct MaterialShaderParam {
    /// Authored record field name.
    pub name: String,
    /// Resolved Fret value shape.
    #[serde(rename = "type")]
    pub ty: MaterialShaderParamType,
    /// Resolved wire type, including tuple lanes, record fields, and enum variants in wire order.
    pub wire_type: String,
    /// Whether the resolved field type admits `null`.
    pub nullable: bool,
    /// Whether the field's struct declaration supplies a default.
    pub has_default: bool,
}

impl MaterialShaderRef {
    /// Returns the wire signature used to match this shader to its host layout.
    pub fn abi(&self) -> MaterialAbi {
        MaterialAbi {
            param_schema_hash: self.param_schema_hash,
            byte_size: self.byte_size,
        }
    }
}

/// Source type of a material parameter. Hosts match these types to their shader reflection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[non_exhaustive]
pub enum MaterialShaderParamType {
    /// `Bool`.
    Bool,
    /// `Int`.
    Int,
    /// `u64`.
    #[serde(rename = "u64")]
    U64,
    /// `Number`.
    Number,
    /// `Ratio`.
    Ratio,
    /// `RatioScale`.
    RatioScale,
    /// `Length`.
    Length,
    /// `Angle`.
    Angle,
    /// `Duration`.
    Duration,
    /// Linear RGBA `Color`.
    Color,
    /// A two-lane numeric tuple or record.
    Vec2,
    /// A three-lane numeric tuple or record.
    Vec3,
    /// A four-lane numeric tuple or record.
    Vec4,
    /// An image asset reference, suitable for host texture validation.
    #[serde(rename = "AssetRef<Image>")]
    Image,
    /// Another resolved Fret type, with its type spelling.
    #[serde(untagged)]
    Other(String),
}

/// Source location of a checked `@material` directive.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct MaterialShaderSite {
    /// Normalized compiler input path, or the source URI when supplied by a source loader.
    pub path: String,
    /// Inclusive start and exclusive end byte offsets.
    pub span: (u32, u32),
}
