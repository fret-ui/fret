use std::sync::Arc;

use smol_str::SmolStr;

use crate::ValueKind;

/// The value kind and nullability of a declared expression input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExprType {
    pub(crate) kind: ValueKind,
    pub(crate) nullable: bool,
}

impl ExprType {
    crate::macros::accessors! {
        /// Runtime representation of a non-null value.
        pub [const] fn kind(&self) -> ValueKind = self.kind;
        /// Whether evaluation may produce null.
        pub [const] fn nullable(&self) -> bool = self.nullable;
    }

    crate::macros::refinements! {
        [const] fn with_nullable(nullable: bool);
    }

    /// Creates an expression type with the given representation and nullability.
    pub const fn new(kind: ValueKind, nullable: bool) -> Self {
        Self { kind, nullable }
    }
}

/// The pinned base-catalog contract for one message value or attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogSignature {
    pub(crate) domain: Option<SmolStr>,
    pub(crate) key: SmolStr,
    pub(crate) attr: Option<SmolStr>,
    pub(crate) has_base_message: bool,
    pub(crate) arguments: Arc<[(SmolStr, ExprType)]>,
}

impl CatalogSignature {
    /// Describes a base catalog message in the default domain.
    pub const fn new(
        key: SmolStr,
        has_base_message: bool,
        arguments: Arc<[(SmolStr, ExprType)]>,
    ) -> Self {
        Self {
            domain: None,
            key,
            attr: None,
            has_base_message,
            arguments,
        }
    }

    crate::macros::accessors! {
        /// Catalog domain, or the profile's default when omitted.
        pub [const] fn domain(&self) -> Option<&SmolStr> = self.domain.as_ref();
        /// Catalog key of the message.
        pub [const] fn key(&self) -> &SmolStr = &self.key;
        /// Optional attribute of the catalog message.
        pub [const] fn attr(&self) -> Option<&SmolStr> = self.attr.as_ref();
        /// Whether the catalog declares a base message for this key.
        pub [const] fn has_base_message(&self) -> bool = self.has_base_message;
        /// Named message arguments. A non-null Object argument declares an inline prompt slot.
        pub fn arguments(&self) -> &[(SmolStr, ExprType)] = &self.arguments;
    }

    crate::macros::refinements! {
        fn with_domain(domain: Option<SmolStr>);
        fn with_attr(attr: Option<SmolStr>);
        fn with_arguments(arguments: Arc<[(SmolStr, ExprType)]>);
    }
}

/// Host-injected localization settings for one source projection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LocalizationProfile {
    /// Domain used for unqualified localization calls.
    pub default_domain: Option<SmolStr>,
    /// Signatures from pinned catalogs, with `None` denoting an unverified catalog set.
    pub catalogs: Option<Arc<[CatalogSignature]>>,
    /// Whether linking rejects absent messages and undeclared arguments.
    pub strict: bool,
}

impl LocalizationProfile {
    /// Applies caller overrides to this configuration.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}
