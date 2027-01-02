//! Panic containment at Win32 `extern "system"` callback boundaries.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Drops a panic payload while containing any secondary panic from its `Drop` impl.
pub(crate) fn drop_panic_payload(payload: Box<dyn Any + Send>) {
    // Guard against custom panic payloads whose Drop impl panics again at the extern "system" boundary.
    if let Err(secondary) = catch_unwind(AssertUnwindSafe(move || {
        drop(payload);
    })) {
        std::mem::forget(secondary);
    }
}

/// Runs `f` across an `extern "system"` boundary, returning `fallback` if `f` panics.
pub(crate) fn catch_ffi_unwind<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            drop_panic_payload(payload);
            fallback
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_ffi_unwind_returns_value_and_contains_panics_and_drop_panics() {
        struct PanicOnDrop;
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("secondary panic while dropping panic payload");
            }
        }

        assert_eq!(catch_ffi_unwind(0, || 42), 42);
        assert_eq!(
            catch_ffi_unwind(99, || -> i32 { panic!("primary panic") }),
            99
        );
        assert_eq!(
            catch_ffi_unwind(7, || -> i32 { std::panic::panic_any(PanicOnDrop) }),
            7
        );
    }
}
