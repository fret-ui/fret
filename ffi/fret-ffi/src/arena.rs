//! Fallible storage for allocations owned by the C boundary.

use std::{
    alloc::{Layout, alloc, dealloc, realloc},
    mem::{self, ManuallyDrop},
    ops::{Deref, DerefMut},
    ptr::{self, NonNull},
    slice,
};

use crate::abi::*;

#[derive(Clone, Copy, Default)]
pub(crate) struct Allocator(FretAllocator);

impl Allocator {
    pub(crate) fn new(vtable: FretAllocator) -> FretResult<Self> {
        match (vtable.alloc_fn, vtable.realloc_fn, vtable.free_fn) {
            (None, None, None) | (Some(_), Some(_), Some(_)) => Ok(Self(vtable)),
            _ => Err(FRET_ERR_INVALID_ARGUMENT),
        }
    }

    fn allocate(self, layout: Layout) -> FretResult<NonNull<u8>> {
        // SAFETY: Layouts are nonempty. A supplied vtable implements the stated allocator contract.
        let ptr = unsafe {
            match self.0.alloc_fn {
                Some(callback) => callback(self.0.user_data, layout.size(), layout.align()).cast(),
                None => alloc(layout),
            }
        };
        self.check_alignment(ptr, layout)
    }

    unsafe fn grow(
        self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
        initialized: usize,
    ) -> FretResult<NonNull<u8>> {
        if self.0.alloc_fn.is_some() {
            // Validate the replacement before relinquishing the original allocation.
            let replacement = self.allocate(new)?;
            // SAFETY: These are distinct blocks from the same allocator, with room for
            // the initialized prefix. The caller relinquishes the old block on success.
            unsafe {
                ptr::copy_nonoverlapping(ptr.as_ptr(), replacement.as_ptr(), initialized);
                self.free(ptr, old);
            }
            return Ok(replacement);
        }
        // SAFETY: The pointer belongs to the global allocator with this layout. Alignment
        // stays the same and a failed reallocation leaves the original allocation live.
        NonNull::new(unsafe { realloc(ptr.as_ptr(), old, new.size()) })
            .ok_or(FRET_ERR_OUT_OF_MEMORY)
    }

    fn check_alignment(self, ptr: *mut u8, layout: Layout) -> FretResult<NonNull<u8>> {
        let ptr = NonNull::new(ptr).ok_or(FRET_ERR_OUT_OF_MEMORY)?;
        if !(ptr.as_ptr() as usize).is_multiple_of(layout.align()) {
            // SAFETY: Only a custom callback can return a misaligned block. Return it
            // to its allocator with the original request before doing any typed access.
            unsafe { self.free(ptr, layout) };
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        Ok(ptr)
    }

    unsafe fn free(self, ptr: NonNull<u8>, layout: Layout) {
        // SAFETY: The pointer, size and alignment match the live allocation from this allocator.
        unsafe {
            match self.0.free_fn {
                Some(callback) => callback(
                    self.0.user_data,
                    ptr.as_ptr().cast(),
                    layout.size(),
                    layout.align(),
                ),
                None => dealloc(ptr.as_ptr(), layout),
            }
        }
    }
}

pub(crate) struct Owned<T> {
    pointer: NonNull<T>,
    allocator: Allocator,
}

impl<T> Owned<T> {
    pub(crate) fn new(value: T, allocator: Allocator) -> FretResult<Self> {
        let pointer = if mem::size_of::<T>() == 0 {
            NonNull::<T>::dangling()
        } else {
            allocator.allocate(Layout::new::<T>())?.cast()
        };
        // SAFETY: This is an aligned, uniquely owned slot for T.
        unsafe { pointer.write(value) };
        Ok(Self { pointer, allocator })
    }

    pub(crate) fn as_ptr(&self) -> *mut T {
        self.pointer.as_ptr()
    }

    pub(crate) fn into_slot(self) -> *mut T {
        ManuallyDrop::new(self).as_ptr()
    }

    pub(crate) unsafe fn from_slot(pointer: NonNull<T>, allocator: Allocator) -> Self {
        Self { pointer, allocator }
    }
}

impl<T> Deref for Owned<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: The slot is initialized while Owned is live.
        unsafe { self.pointer.as_ref() }
    }
}

impl<T> DerefMut for Owned<T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: All access to the slot is exclusive when taking a mutable reference.
        unsafe { self.pointer.as_mut() }
    }
}

impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: Owned drops its unique, initialized slot once, then frees the matching layout.
        unsafe {
            self.pointer.drop_in_place();
            if mem::size_of::<T>() != 0 {
                self.allocator.free(self.pointer.cast(), Layout::new::<T>());
            }
        }
    }
}

pub(crate) struct Buffer<T: Copy> {
    pointer: NonNull<T>,
    len: usize,
    capacity: usize,
    allocator: Allocator,
}

impl<T: Copy> Buffer<T> {
    pub(crate) fn new(allocator: Allocator) -> Self {
        Self {
            pointer: NonNull::dangling(),
            len: 0,
            capacity: 0,
            allocator,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        self.len = self.len.min(len);
    }

    pub(crate) fn reserve(&mut self, additional: usize) -> FretResult<()> {
        let needed = self.len.checked_add(additional).ok_or(FRET_ERR_CAPACITY)?;
        if needed <= self.capacity {
            return Ok(());
        }
        let capacity = needed.max(self.capacity.saturating_mul(2)).max(4);
        let layout = Layout::array::<T>(capacity).map_err(|_| FRET_ERR_CAPACITY)?;
        if layout.size() != 0 {
            self.pointer = if self.capacity == 0 {
                self.allocator.allocate(layout)?.cast()
            } else {
                let previous = Layout::array::<T>(self.capacity).map_err(|_| FRET_ERR_CAPACITY)?;
                // SAFETY: The previous layout describes this buffer's live allocation,
                // whose prefix of len elements is initialized. The new layout is larger.
                unsafe {
                    self.allocator.grow(
                        self.pointer.cast(),
                        previous,
                        layout,
                        self.len * mem::size_of::<T>(),
                    )?
                }
                .cast()
            };
        }
        self.capacity = capacity;
        Ok(())
    }

    pub(crate) fn push(&mut self, value: T) -> FretResult<()> {
        self.reserve(1)?;
        self.push_reserved(value);
        Ok(())
    }

    pub(crate) fn push_reserved(&mut self, value: T) {
        assert!(self.len < self.capacity);
        // SAFETY: len < capacity and the slot is uninitialized or logically dead.
        unsafe { self.pointer.as_ptr().add(self.len).write(value) };
        self.len += 1;
    }

    pub(crate) fn extend_from_slice(&mut self, source: &[T]) -> FretResult<()> {
        self.reserve(source.len())?;
        self.extend_reserved(source);
        Ok(())
    }

    pub(crate) fn extend_reserved(&mut self, source: &[T]) {
        assert!(source.len() <= self.capacity - self.len);
        // SAFETY: Capacity covers the write, and the immutable source cannot alias this buffer.
        unsafe {
            ptr::copy_nonoverlapping(
                source.as_ptr(),
                self.pointer.as_ptr().add(self.len),
                source.len(),
            );
        }
        self.len += source.len();
    }

    pub(crate) fn resize(&mut self, len: usize, value: T) -> FretResult<()> {
        if len > self.len {
            self.reserve(len - self.len)?;
            while self.len < len {
                // SAFETY: All new slots lie inside the reserved capacity.
                unsafe { self.pointer.as_ptr().add(self.len).write(value) };
                self.len += 1;
            }
        } else {
            self.len = len;
        }
        Ok(())
    }
}

impl<T: Copy> Deref for Buffer<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: The prefix below len is initialized, including when it is empty.
        unsafe { slice::from_raw_parts(self.pointer.as_ptr(), self.len) }
    }
}

impl<T: Copy> DerefMut for Buffer<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: The initialized prefix is exclusively borrowed.
        unsafe { slice::from_raw_parts_mut(self.pointer.as_ptr(), self.len) }
    }
}

impl<T: Copy> Drop for Buffer<T> {
    fn drop(&mut self) {
        if self.capacity != 0 && mem::size_of::<T>() != 0 {
            let layout = Layout::array::<T>(self.capacity).expect("allocated layout");
            // SAFETY: The allocation still uses this allocator and layout. T is Copy.
            unsafe { self.allocator.free(self.pointer.cast(), layout) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;

    use super::*;
    use crate::telemetry::FretTelemetryIngress;

    #[derive(Default)]
    struct Allocations {
        misalign: bool,
        live: usize,
    }

    unsafe extern "C" fn allocate(state: *mut c_void, size: usize, align: usize) -> *mut c_void {
        let state = unsafe { &mut *state.cast::<Allocations>() };
        let offset = usize::from(state.misalign);
        let base = unsafe { alloc(Layout::from_size_align(size + offset, align).unwrap()) };
        if base.is_null() {
            return base.cast();
        }
        state.live += 1;
        unsafe { base.add(offset).cast() }
    }

    unsafe extern "C" fn free(state: *mut c_void, ptr: *mut c_void, size: usize, align: usize) {
        let state = unsafe { &mut *state.cast::<Allocations>() };
        let offset = usize::from(!(ptr as usize).is_multiple_of(align));
        state.live -= 1;
        unsafe {
            dealloc(
                ptr.cast::<u8>().sub(offset),
                Layout::from_size_align(size + offset, align).unwrap(),
            );
        }
    }

    unsafe extern "C" fn grow(
        state: *mut c_void,
        ptr: *mut c_void,
        old: usize,
        new: usize,
        align: usize,
    ) -> *mut c_void {
        let replacement = unsafe { allocate(state, new, align) };
        if !replacement.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(ptr.cast::<u8>(), replacement.cast::<u8>(), old);
                free(state, ptr, old, align);
            }
        }
        replacement
    }

    #[test]
    fn custom_allocations_must_be_aligned_before_typed_access() {
        let mut state = Allocations {
            misalign: true,
            ..Allocations::default()
        };
        let allocator = Allocator::new(FretAllocator {
            alloc_fn: Some(allocate),
            realloc_fn: Some(grow),
            free_fn: Some(free),
            user_data: ptr::from_mut(&mut state).cast(),
        })
        .unwrap();
        assert_eq!(Layout::new::<FretTelemetryIngress>().align(), 64);
        assert!(matches!(
            Owned::new(FretTelemetryIngress::default(), allocator),
            Err(FRET_ERR_INVALID_ARGUMENT)
        ));
        assert_eq!(state.live, 0);

        state.misalign = false;
        let mut buffer = Buffer::new(allocator);
        buffer.push(42u64).unwrap();
        state.misalign = true;
        assert_eq!(buffer.reserve(10), Err(FRET_ERR_INVALID_ARGUMENT));
        assert_eq!(&*buffer, &[42]);
        assert_eq!(state.live, 1);

        state.misalign = false;
        buffer.reserve(10).unwrap();
        buffer.push(7).unwrap();
        assert_eq!(&*buffer, &[42, 7]);
        drop(buffer);
        assert_eq!(state.live, 0);
    }
}
