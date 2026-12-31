use fret_core::{LockOwner, input::InputDeviceId};

use crate::HostWindowId;

/// Accumulated relative motion for a single window, device, and pointer lock lifetime.
#[derive(Debug)]
pub struct MouseMotion {
    window: HostWindowId,
    device: InputDeviceId,
    owner: LockOwner,
    lock_generation: u64,
    delta: [f64; 2],
    samples: u32,
}

impl MouseMotion {
    /// Native window receiving this motion.
    pub fn window(&self) -> HostWindowId {
        self.window
    }

    /// Input device that supplied all samples in the batch.
    pub fn device(&self) -> InputDeviceId {
        self.device
    }

    /// Pointer lock owner when the samples were collected.
    pub fn owner(&self) -> LockOwner {
        self.owner
    }

    /// Generation distinguishing successive locks held by the same owner.
    pub fn lock_generation(&self) -> u64 {
        self.lock_generation
    }

    /// Summed horizontal and vertical displacement in the source's coordinate units.
    pub fn delta(&self) -> [f64; 2] {
        self.delta
    }

    /// Saturating count of contributions to the summed displacement.
    pub fn samples(&self) -> u32 {
        self.samples
    }
}

/// Coalesces mouse displacement until the host drains it at an event boundary.
#[derive(Debug, Default)]
pub struct MouseMotionBatch(Option<MouseMotion>);

impl MouseMotionBatch {
    /// Reports whether pending motion belongs to another window or device and must flush first.
    pub fn precedes_window_event(
        &self,
        window: HostWindowId,
        device: Option<InputDeviceId>,
    ) -> bool {
        self.0
            .as_ref()
            .is_some_and(|motion| motion.window != window || Some(motion.device) != device)
    }

    /// Detects unlocked cursor motion back toward the press position while a batch is pending.
    pub fn cursor_retracts<P: Copy + Into<[f64; 2]>>(
        &self,
        press: Option<P>,
        cursor: Option<P>,
        next: P,
    ) -> bool {
        self.0
            .as_ref()
            .is_some_and(|motion| motion.owner == LockOwner::None)
            && press.zip(cursor).is_some_and(|(press, cursor)| {
                let [x, y] = press.into();
                let distance = |point: P| {
                    let [px, py] = point.into();
                    (px - x).powi(2) + (py - y).powi(2)
                };
                distance(next) < distance(cursor)
            })
    }

    /// Updates the cursor baseline and accumulates unlocked displacement using generation zero.
    pub fn cursor_moved<P: Copy + Into<[f64; 2]>>(
        &mut self,
        window: HostWindowId,
        device: InputDeviceId,
        owner: LockOwner,
        cursor: &mut Option<P>,
        position: P,
    ) {
        self.cursor_moved_with_generation(window, device, (owner, 0), cursor, position);
    }

    /// Updates the cursor and batches unlocked deltas under the supplied lock generation.
    pub fn cursor_moved_with_generation<P: Copy + Into<[f64; 2]>>(
        &mut self,
        window: HostWindowId,
        device: InputDeviceId,
        (owner, generation): (LockOwner, u64),
        cursor: &mut Option<P>,
        position: P,
    ) {
        let prior = cursor.replace(position).unwrap_or(position);
        if owner == LockOwner::None {
            let [x, y] = position.into();
            let [prior_x, prior_y] = prior.into();
            self.push_with_generation(
                window,
                device,
                (owner, generation),
                [x - prior_x, y - prior_y],
            );
        }
    }

    /// Adds a relative sample using lock generation zero.
    pub fn push(
        &mut self,
        window: HostWindowId,
        device: InputDeviceId,
        owner: LockOwner,
        delta: [f64; 2],
    ) {
        self.push_with_generation(window, device, (owner, 0), delta);
    }

    /// Accumulates a sample, discarding stale lock data. Drain before changing windows or devices.
    pub fn push_with_generation(
        &mut self,
        window: HostWindowId,
        device: InputDeviceId,
        (owner, lock_generation): (LockOwner, u64),
        delta: [f64; 2],
    ) {
        self.0.take_if(|motion| {
            motion.window == window
                && motion.device == device
                && (motion.owner, motion.lock_generation) != (owner, lock_generation)
        });
        let motion = self.0.get_or_insert(MouseMotion {
            window,
            device,
            owner,
            lock_generation,
            delta: [0.0; 2],
            samples: 0,
        });
        debug_assert_eq!(
            (
                motion.window,
                motion.device,
                motion.owner,
                motion.lock_generation
            ),
            (window, device, owner, lock_generation)
        );
        motion.samples = motion.samples.saturating_add(1);
        for (total, step) in motion.delta.iter_mut().zip(delta) {
            *total += step;
        }
    }

    /// Transfers the accumulated motion to the caller and clears the batch.
    pub fn take(&mut self) -> Option<MouseMotion> {
        self.0.take()
    }

    /// Discards samples queued for a revoked pointer lock.
    pub fn discard_locked(&mut self, window: HostWindowId, owner: LockOwner) {
        self.0
            .take_if(|motion| motion.window == window && motion.owner == owner);
    }
}
