//! Keyboard toggle state on the calling input queue.

/// Caps Lock and Num Lock toggle states, in that order.
pub fn lock_keys() -> [bool; 2] {
    [
        winsafe::GetKeyState(winsafe::co::VK::CAPITAL).1,
        winsafe::GetKeyState(winsafe::co::VK::NUMLOCK).1,
    ]
}
