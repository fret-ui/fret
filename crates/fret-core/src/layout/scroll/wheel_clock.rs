//! Per-tree wheel starts between two injected wall-clock samples.

use crate::NodeId;
use rustc_hash::FxHashMap;
use slotmap::SecondaryMap;

// Dispatch can be suspended by a controller before a wheel axis starts.
// Keep birth times and the policy for admitting those starts on the same clock.
#[derive(Debug, Default)]
pub(crate) struct WheelClock {
    pub(crate) interval: Option<(u64, u64)>,
    pub(crate) started_ns: FxHashMap<NodeId, [Option<u64>; 2]>,
    pub(crate) wheel_glides: SecondaryMap<NodeId, bool>,
    pub(crate) dispatch_glide: bool,
    pub(crate) deferred_glide: bool,
}
