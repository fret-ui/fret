use fret_core::{MotionSampleLease, NodeId, OccupantId, UiTree, behaviors::MotionProperty};

/// Leased scalar motion channel that applies offsets relative to an initial authored baseline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SampleChannel {
    lease: MotionSampleLease,
    property: MotionProperty,
    base: f32,
    last_written: Option<f32>,
}

impl SampleChannel {
    pub(crate) fn acquire(
        tree: &mut UiTree,
        node: NodeId,
        property: MotionProperty,
    ) -> Option<Self> {
        Some(Self {
            lease: tree.lease_motion_sample(node, property)?,
            property,
            base: tree.motion_sample(node, property)?[0],
            last_written: None,
        })
    }

    pub(crate) fn occupant(self) -> OccupantId {
        self.lease.occupant()
    }

    pub(crate) fn node(self) -> NodeId {
        self.lease.occupant().node()
    }

    pub(crate) fn base(self) -> f32 {
        self.base
    }

    pub(crate) fn is_lease_live(self, tree: &UiTree) -> bool {
        tree.motion_sample_lease_live(self.lease)
    }

    pub(crate) fn is_live(
        &self,
        tree: &UiTree,
        occupant: OccupantId,
        property: MotionProperty,
    ) -> bool {
        self.property == property
            && self.lease.occupant() == occupant
            && tree.motion_sample_lease_live(self.lease)
    }

    pub(crate) fn write(self, tree: &mut UiTree, value: f32) {
        let _ = tree.write_leased_motion_sample(self.lease, Some([value, 0.0, 0.0, 0.0]));
    }

    pub(crate) fn translate(self, tree: &mut UiTree, offset: f32) {
        self.write(tree, self.base + offset);
    }

    pub(crate) fn write_offset(&mut self, tree: &mut UiTree, offset: f32) -> bool {
        let value = self.base + offset;
        if !value.is_finite() {
            return false;
        }
        if self
            .last_written
            .is_some_and(|prev| (prev - value).abs() <= 1e-4)
            && tree.motion_sample_lease_live(self.lease)
        {
            return true;
        }
        if tree.write_leased_motion_sample(self.lease, Some([value, 0.0, 0.0, 0.0])) {
            self.last_written = Some(value);
            true
        } else {
            self.last_written = None;
            false
        }
    }

    pub(crate) fn release(self, tree: &mut UiTree) {
        let _ = tree.release_motion_sample(self.lease);
    }
}
