//! Identifiers and path contracts shared by the reactive store.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
/// A reactive graph update was rejected before publication.
pub enum StoreError {
    #[error("invalid computed path {0:?}")]
    /// The path is outside this store's interner.
    InvalidPath(PathId),
    #[error("computed paths contain a dependency cycle")]
    /// The proposed computed dependencies contain a cycle.
    Cycle,
    #[error("path {0:?} conflicts with an active extern contract")]
    /// The computed declaration conflicts with a mounted extern contract.
    Extern(PathId),
}
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
/// Identity of the store that owns paths and mounts.
pub struct StoreId(pub(super) u64);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MountToken(pub(crate) u64);

data_records! {
    [Clone, PartialEq, Eq] pub(crate) struct Extern {
        pub read_only: bool, pub secret: bool, pub bundle_type: crate::runtime::ExternType,
    }
    [Clone, Default] pub(crate) struct PathState {
        pub(super) computed: Option<Arc<Computed>>, pub(super) revision: u64, pub(super) rank_index: u32, pub(super) origin: PathOrigin,
        pub(super) initialized: bool, pub(super) queued: bool, pub(super) secret: Option<UiValue>, pub(super) extern_refs: Option<(Extern, u32)>,
        pub(super) bundle_readback: bool, pub(super) input_generation: u64, pub(crate) fault: Option<crate::expr::EvalFault>,
    }
}

impl PathState {
    pub(super) fn values_equal(&self, left: &UiValue, right: &UiValue) -> bool {
        if self.computed.is_some() {
            computed_values_equal(left, right)
        } else {
            values_equal(left, right)
        }
    }

    pub(crate) fn check_read_fault(&self) -> Result<(), EvalError> {
        match self.fault {
            Some(fault) if self.secret.is_none() => Err(EvalError::Arithmetic(fault)),
            _ => Ok(()),
        }
    }

    pub(super) fn can_buffer_format(&self) -> bool {
        self.secret.is_none()
    }
}

impl Extern {
    pub(super) fn accepts_kind(&self, kind: ValueKind) -> bool {
        self.bundle_type.accepts_kind(kind)
    }

    pub(crate) fn accepts_value(&self, value: &UiValue) -> bool {
        self.bundle_type.accepts_value(value)
    }
}

pub(crate) fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}
