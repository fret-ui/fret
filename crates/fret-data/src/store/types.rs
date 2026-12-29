//! Identifiers and path contracts shared by the reactive store.

use super::*;
use std::sync::OnceLock;
use zeroize::{Zeroize, Zeroizing};

/// Zeroize-backed storage for `PathPrivacy::Secret` values.
/// String secrets live in `Zeroizing<String>` without materializing an unzeroized `Arc<str>`
/// until a caller needs a `UiValue`, for example through `DataStore::get()`.
pub(crate) struct SecretSlot(SecretPayload);

enum SecretPayload {
    Text {
        bytes: Zeroizing<String>,
        cached_ui_value: OnceLock<UiValue>,
    },
    Value(UiValue),
}

impl fmt::Debug for SecretSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretSlot(<redacted>)")
    }
}

impl Clone for SecretSlot {
    fn clone(&self) -> Self {
        match &self.0 {
            SecretPayload::Text { bytes, .. } => Self::from_str(bytes.as_str()),
            SecretPayload::Value(value) => Self(SecretPayload::Value(value.clone())),
        }
    }
}

impl SecretSlot {
    pub(super) fn dynamic_mut(&mut self) -> Option<&mut UiValue> {
        match &mut self.0 {
            SecretPayload::Value(value) => Some(value),
            SecretPayload::Text { .. } => None,
        }
    }

    pub(crate) fn from_str(text: &str) -> Self {
        Self(SecretPayload::Text {
            bytes: Zeroizing::new(text.to_owned()),
            cached_ui_value: OnceLock::new(),
        })
    }

    pub(crate) fn from_string(text: String) -> Self {
        Self(SecretPayload::Text {
            bytes: Zeroizing::new(text),
            cached_ui_value: OnceLock::new(),
        })
    }

    pub(crate) fn from_value(value: UiValue) -> Self {
        match value {
            UiValue::Str(text) => Self::from_str(text.as_ref()),
            other => Self(SecretPayload::Value(other)),
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match &self.0 {
            SecretPayload::Text { bytes, .. } => Some(bytes.as_str()),
            SecretPayload::Value(_) => None,
        }
    }

    pub(crate) fn as_ui_value(&self) -> &UiValue {
        match &self.0 {
            SecretPayload::Text {
                bytes,
                cached_ui_value,
            } => cached_ui_value.get_or_init(|| UiValue::Str(Arc::from(bytes.as_str()))),
            SecretPayload::Value(value) => value,
        }
    }

    pub(crate) fn equals_value(
        &self,
        other: &UiValue,
        compare: impl FnOnce(&UiValue, &UiValue) -> bool,
    ) -> bool {
        match (&self.0, other) {
            (SecretPayload::Text { bytes, .. }, UiValue::Str(text)) => {
                bytes.as_str() == text.as_ref()
            }
            (SecretPayload::Text { .. }, _) => false,
            (SecretPayload::Value(current), other) => compare(current, other),
        }
    }

    pub(crate) fn replace_str(&mut self, text: &str) -> bool {
        match &mut self.0 {
            SecretPayload::Text {
                bytes,
                cached_ui_value,
            } => {
                if bytes.as_str() == text {
                    return false;
                }
                bytes.zeroize();
                bytes.push_str(text);
                cached_ui_value.take();
                true
            }
            SecretPayload::Value(_) => {
                *self = Self::from_str(text);
                true
            }
        }
    }

    pub(crate) fn replace_value(&mut self, value: UiValue) {
        match value {
            UiValue::Str(text) => {
                let _ = self.replace_str(text.as_ref());
            }
            other => {
                *self = Self(SecretPayload::Value(other));
            }
        }
    }

    pub(crate) fn into_ui_value(self) -> UiValue {
        match self.0 {
            SecretPayload::Text {
                bytes,
                cached_ui_value,
            } => cached_ui_value
                .into_inner()
                .unwrap_or_else(|| UiValue::Str(Arc::from(bytes.as_str()))),
            SecretPayload::Value(value) => value,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_cached_ui_value(&self) -> bool {
        matches!(
            &self.0,
            SecretPayload::Text { cached_ui_value, .. } if cached_ui_value.get().is_some()
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
/// A reactive graph update was rejected before publication.
pub enum StoreError {
    /// The keyed table was dropped or belongs to another store.
    #[error("unknown keyed table")]
    UnknownTable,
    /// The key is outside the table key domain.
    #[error("expected a discrete table key")]
    InvalidTableKey,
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
        pub(super) initialized: bool, pub(super) queued: bool, pub(super) secret: Option<SecretSlot>, pub(super) extern_refs: Option<(Extern, u32)>,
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
