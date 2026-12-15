use fret_core::{LockOwner, input::InputDeviceId};

use crate::HostWindowId;

#[derive(Debug)]
pub struct MouseMotion {
    pub window: HostWindowId,
    pub device: InputDeviceId,
    pub owner: LockOwner,
    pub lock_generation: u64,
    pub delta: [f64; 2],
    pub samples: u32,
}

#[derive(Debug, Default)]
pub struct MouseMotionBatch(Option<MouseMotion>);

impl MouseMotionBatch {
    pub fn precedes_window_event(
        &self,
        window: HostWindowId,
        device: Option<InputDeviceId>,
    ) -> bool {
        self.0
            .as_ref()
            .is_some_and(|motion| motion.window != window || Some(motion.device) != device)
    }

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

    pub fn push(
        &mut self,
        window: HostWindowId,
        device: InputDeviceId,
        owner: LockOwner,
        delta: [f64; 2],
    ) {
        self.push_with_generation(window, device, (owner, 0), delta);
    }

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

    pub fn take(&mut self) -> Option<MouseMotion> {
        self.0.take()
    }

    /// Discards samples queued for a revoked pointer lock.
    pub fn discard_locked(&mut self, window: HostWindowId, owner: LockOwner) {
        self.0
            .take_if(|motion| motion.window == window && motion.owner == owner);
    }
}
