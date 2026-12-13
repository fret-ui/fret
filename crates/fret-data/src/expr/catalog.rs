use std::sync::Arc;

use smol_str::SmolStr;

use crate::ValueKind;

/// The value kind and nullability of a declared expression input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExprType {
    /// Runtime representation of a non-null value.
    pub kind: ValueKind,
    /// Whether evaluation may produce null.
    pub nullable: bool,
}

impl ExprType {
    /// Creates an expression type with the given representation and nullability.
    pub const fn new(kind: ValueKind, nullable: bool) -> Self {
        Self { kind, nullable }
    }
}

/// The pinned base-catalog contract for one message value or attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogSignature {
    /// Catalog domain, or the profile's default when omitted.
    pub domain: Option<SmolStr>,
    /// Catalog key of the message.
    pub key: SmolStr,
    /// Optional attribute of the catalog message.
    pub attr: Option<SmolStr>,
    /// Whether the catalog declares a base message for this key.
    pub has_base_message: bool,
    /// Named message arguments. A non-null Object argument declares an inline prompt slot.
    pub arguments: Arc<[(SmolStr, ExprType)]>,
}

/// Host-injected localization settings for one source projection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalizationProfile {
    /// Domain used for unqualified localization calls.
    pub default_domain: Option<SmolStr>,
    /// Signatures from pinned catalogs, with `None` denoting an unverified catalog set.
    pub catalogs: Option<Arc<[CatalogSignature]>>,
    /// Whether linking rejects absent messages and undeclared arguments.
    pub strict: bool,
}
