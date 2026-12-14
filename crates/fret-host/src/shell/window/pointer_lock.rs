use fret_core::{LockOwner, SurfaceMapping};

use super::{NativeWindow, PointerCaptureFallback};
use crate::HostWindowId;
use crate::driver_core::PhysicalPress;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum SessionPointerLock {
    #[default]
    Free,
    Active {
        window: HostWindowId,
        owner: LockOwner,
        generation: u64,
        hide_cursor: bool,
        scrub_press: Option<PhysicalPress>,
        scrub_mapping: Option<SurfaceMapping>,
    },
    Releasing {
        window: HostWindowId,
        owner: LockOwner,
        generation: u64,
    },
}

#[derive(Debug, Default)]
pub(in crate::session) struct PointerLock {
    state: SessionPointerLock,
    next_generation: u64,
}

#[derive(Clone, Copy)]
struct Acquire {
    owner: LockOwner,
    hide_cursor: bool,
    scrub_press: Option<PhysicalPress>,
    scrub_mapping: Option<SurfaceMapping>,
}

impl PointerLock {
    pub(in crate::session) fn locked_window(&self) -> Option<(HostWindowId, LockOwner)> {
        match self.state {
            SessionPointerLock::Active { window, owner, .. } => Some((window, owner)),
            _ => None,
        }
    }

    pub(in crate::session) fn held_in(&self, id: HostWindowId) -> bool {
        match self.state {
            SessionPointerLock::Free => false,
            SessionPointerLock::Active { window, .. }
            | SessionPointerLock::Releasing { window, .. } => window == id,
        }
    }

    pub(in crate::session) fn owner(&self, id: HostWindowId) -> LockOwner {
        self.locked_window()
            .filter(|(window, _)| *window == id)
            .map_or(LockOwner::None, |(_, owner)| owner)
    }

    pub(in crate::session) fn motion_key(
        &self,
        id: HostWindowId,
        native: &NativeWindow,
    ) -> (LockOwner, u64) {
        match self.state {
            SessionPointerLock::Active {
                window,
                owner,
                generation,
                ..
            } if window == id => {
                let owner = if owner == LockOwner::FretWidget && !native.continuous_grab.is_active()
                {
                    LockOwner::None
                } else {
                    owner
                };
                (owner, generation)
            }
            _ => (LockOwner::None, 0),
        }
    }

    pub(in crate::session) fn scrub_press(&self, id: HostWindowId) -> Option<PhysicalPress> {
        match self.state {
            SessionPointerLock::Active {
                window,
                scrub_press,
                ..
            } if window == id => scrub_press,
            _ => None,
        }
    }

    pub(in crate::session) fn scrub_mapping(&self, id: HostWindowId) -> Option<SurfaceMapping> {
        match self.state {
            SessionPointerLock::Active {
                window,
                scrub_mapping,
                ..
            } if window == id => scrub_mapping,
            _ => None,
        }
    }

    fn acquire(
        &mut self,
        id: HostWindowId,
        request: Acquire,
        begin: impl FnOnce() -> bool,
    ) -> bool {
        match &mut self.state {
            SessionPointerLock::Free => {
                if !begin() {
                    return false;
                }
                self.next_generation += 1;
                self.state = SessionPointerLock::Active {
                    window: id,
                    owner: request.owner,
                    generation: self.next_generation,
                    hide_cursor: request.hide_cursor,
                    scrub_press: request.scrub_press,
                    scrub_mapping: request.scrub_mapping,
                };
                true
            }
            SessionPointerLock::Active {
                window,
                owner,
                hide_cursor,
                scrub_press,
                ..
            } if *window == id
                && *owner == request.owner
                && scrub_press
                    .zip(request.scrub_press)
                    .is_none_or(|(held, next)| held == next) =>
            {
                *hide_cursor = request.hide_cursor;
                *scrub_press = scrub_press.or(request.scrub_press);
                true
            }
            _ => false,
        }
    }

    pub(in crate::session) fn set(
        &mut self,
        id: HostWindowId,
        window: &mut NativeWindow,
        owner: LockOwner,
    ) -> bool {
        match owner {
            LockOwner::None => self.release(id, window),
            LockOwner::FretWidget => {
                self.widget(id, window, None, true, true, PointerCaptureFallback::Cancel)
            }
            owner => {
                let acquired = self.acquire(
                    id,
                    Acquire {
                        owner,
                        hide_cursor: true,
                        scrub_press: None,
                        scrub_mapping: None,
                    },
                    || window.begin_pointer_capture(owner),
                );
                if acquired {
                    window.set_capture_cursor(false);
                }
                acquired
            }
        }
    }

    pub(in crate::session) fn widget(
        &mut self,
        id: HostWindowId,
        window: &mut NativeWindow,
        press: Option<PhysicalPress>,
        request: bool,
        hide_cursor: bool,
        fallback: PointerCaptureFallback,
    ) -> bool {
        if !request {
            if press
                .zip(self.scrub_press(id))
                .is_some_and(|(press, held)| press != held)
            {
                return true;
            }
            return match self.state {
                SessionPointerLock::Active {
                    owner: LockOwner::FretWidget,
                    ..
                }
                | SessionPointerLock::Releasing {
                    owner: LockOwner::FretWidget,
                    ..
                } => self.release(id, window),
                _ => true,
            };
        }
        let owner = LockOwner::FretWidget;
        let acquired = self.acquire(
            id,
            Acquire {
                owner,
                hide_cursor,
                scrub_press: press,
                scrub_mapping: Some(window.input_mapping()),
            },
            || window.begin_pointer_capture(owner) || fallback == PointerCaptureFallback::Retain,
        );
        if acquired && window.continuous_grab.is_active() {
            window.set_capture_cursor(!hide_cursor);
        }
        acquired
    }

    fn release_with(&mut self, id: HostWindowId, end: impl FnOnce(LockOwner) -> bool) -> bool {
        match self.state {
            SessionPointerLock::Active {
                window,
                owner,
                generation,
                ..
            }
            | SessionPointerLock::Releasing {
                window,
                owner,
                generation,
            } if window == id => {
                self.state = SessionPointerLock::Releasing {
                    window,
                    owner,
                    generation,
                };
                let released = end(owner);
                if released {
                    self.state = SessionPointerLock::Free;
                }
                released
            }
            _ => true,
        }
    }

    pub(in crate::session) fn release(
        &mut self,
        id: HostWindowId,
        window: &mut NativeWindow,
    ) -> bool {
        self.release_with(id, |owner| window.end_pointer_capture(owner))
    }

    pub(in crate::session) fn retry(&mut self, windows: &mut super::Windows) -> bool {
        let SessionPointerLock::Releasing { window, .. } = self.state else {
            return false;
        };
        if let Some(native) = windows.get_mut(&window) {
            !self.release(window, native)
        } else {
            self.state = SessionPointerLock::Free;
            false
        }
    }

    pub(in crate::session) fn forget_destroyed_window(&mut self, id: HostWindowId) {
        if self.held_in(id) {
            self.state = SessionPointerLock::Free;
        }
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn adopt_scrub(
        &mut self,
        id: HostWindowId,
        press: PhysicalPress,
        mapping: SurfaceMapping,
    ) {
        assert!(self.acquire(
            id,
            Acquire {
                owner: LockOwner::FretWidget,
                hide_cursor: true,
                scrub_press: Some(press),
                scrub_mapping: Some(mapping),
            },
            || true
        ));
    }
}

#[test]
fn pending_native_release_excludes_every_owner_until_retry_or_destruction() {
    let first = HostWindowId::PRIMARY;
    let second = HostWindowId(first.0 + 1);
    for owner in [
        LockOwner::FretWidget,
        LockOwner::EngineFpsLook,
        LockOwner::EngineCameraOrbit,
    ] {
        let mut lock = PointerLock::default();
        let request = Acquire {
            owner,
            hide_cursor: true,
            scrub_press: None,
            scrub_mapping: None,
        };
        assert!(lock.acquire(first, request, || true));
        assert_eq!(lock.locked_window(), Some((first, owner)));
        assert!(!lock.release_with(first, |held| {
            assert_eq!(held, owner);
            false
        }));
        assert_eq!(lock.locked_window(), None);
        assert!(lock.held_in(first));
        for id in [first, second] {
            assert!(!lock.acquire(id, request, || panic!("native release is unresolved")));
        }
        lock.forget_destroyed_window(second);
        assert!(lock.held_in(first));
        assert!(lock.release_with(first, |held| {
            assert_eq!(held, owner);
            true
        }));
        assert!(lock.acquire(second, request, || true));
        assert_eq!(lock.next_generation, 2);
        assert!(!lock.release_with(second, |_| false));
        lock.forget_destroyed_window(second);
        assert!(lock.acquire(first, request, || true));
        assert_eq!(lock.next_generation, 3);
    }
}
