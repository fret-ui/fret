//! System keyboard state.
use objc2_app_kit::{NSEvent, NSEventModifierFlags};

/// Whether Caps Lock is active in the current modifier flags.
pub fn caps_lock_active() -> bool {
    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::CapsLock)
}
