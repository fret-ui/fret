/// Identifies one live template or projected slot instance. IDs are never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
pub struct InstanceId(pub(crate) u64);
