use core::fmt;
use zeroize::Zeroize;

/// Offset tag selecting frame scratch bytes over the read-only string pool.
pub const STR_REF_SCRATCH_BIT: u32 = 1 << 31;

/// An eight-byte reference into a read-only string pool or the current frame's scratch bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StrRef {
    /// Byte offset with [`STR_REF_SCRATCH_BIT`] set for scratch strings.
    pub offset: u32,
    /// UTF-8 byte length.
    pub len: u32,
}

impl StrRef {
    /// Mask selecting the byte offset without its storage tag.
    pub const OFFSET_MASK: u32 = !STR_REF_SCRATCH_BIT;

    /// References a string in the read-only pool. The offset must fit in 31 bits.
    pub const fn from_rom(offset: u32, len: u32) -> Option<Self> {
        if offset > Self::OFFSET_MASK {
            return None;
        }
        Some(Self { offset, len })
    }

    /// References a string in the current frame. The offset must fit in 31 bits.
    pub const fn from_scratch(offset: u32, len: u32) -> Option<Self> {
        if offset > Self::OFFSET_MASK {
            return None;
        }
        Some(Self {
            offset: offset | STR_REF_SCRATCH_BIT,
            len,
        })
    }

    /// Returns whether this reference uses frame-local storage.
    pub const fn is_scratch(self) -> bool {
        self.offset & STR_REF_SCRATCH_BIT != 0
    }

    /// Returns the untagged byte offset in the selected storage.
    pub const fn byte_offset(self) -> usize {
        (self.offset & Self::OFFSET_MASK) as usize
    }
}

/// Reusable UTF-8 storage for formatted or localized text evaluated during a frame.
#[derive(Debug, Default)]
pub struct FrameScratchBytes {
    bytes: Vec<u8>,
}

impl FrameScratchBytes {
    /// Preallocates space up to the arena's addressable size, when memory is available.
    pub fn with_capacity(capacity: usize) -> Self {
        let mut arena = Self::default();
        let _ = arena
            .bytes
            .try_reserve_exact(capacity.min(StrRef::OFFSET_MASK as usize));
        arena
    }

    /// Clears the current bytes and retains capacity. Scratch references from the prior frame expire.
    pub fn reset_frame(&mut self) {
        scrub_suffix(&mut self.bytes, 0);
    }

    pub(crate) fn checkpoint(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn rollback(&mut self, checkpoint: usize) {
        if checkpoint < self.bytes.len() {
            scrub_suffix(&mut self.bytes, checkpoint);
        }
    }

    /// Appends UTF-8 text, returning `None` when the arena cannot reserve space for it.
    pub fn push_str(&mut self, text: &str) -> Option<StrRef> {
        let handle = StrRef::from_scratch(self.bytes.len() as u32, text.len().try_into().ok()?)?;
        append(&mut self.bytes, text).ok()?;
        Some(handle)
    }

    /// Writes formatted UTF-8 directly into scratch. Rolls back the append if formatting fails.
    pub fn write_fmt(&mut self, args: fmt::Arguments<'_>) -> Option<StrRef> {
        let start = self.bytes.len();
        if start >= STR_REF_SCRATCH_BIT as usize {
            return None;
        }
        if fmt::write(&mut ScratchWriter(&mut self.bytes), args).is_err() {
            scrub_suffix(&mut self.bytes, start);
            return None;
        }
        StrRef::from_scratch(start as u32, (self.bytes.len() - start) as u32)
    }

    /// Borrows a string after checking its byte range and UTF-8 in the selected storage.
    pub fn resolve<'a>(&'a self, rom: &'a [u8], handle: StrRef) -> Option<&'a str> {
        let bytes = if handle.is_scratch() {
            &self.bytes
        } else {
            rom
        };
        let start = handle.byte_offset();
        let end = start.checked_add(handle.len as usize)?;
        core::str::from_utf8(bytes.get(start..end)?).ok()
    }
}

impl Drop for FrameScratchBytes {
    fn drop(&mut self) {
        self.reset_frame();
    }
}

fn scrub_suffix(bytes: &mut Vec<u8>, start: usize) {
    bytes[start..].zeroize();
    bytes.truncate(start);
}

struct ScratchWriter<'a>(&'a mut Vec<u8>);

impl fmt::Write for ScratchWriter<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        append(self.0, text)
    }
}

fn append(bytes: &mut Vec<u8>, text: &str) -> fmt::Result {
    if text.len() > STR_REF_SCRATCH_BIT as usize - bytes.len() {
        return Err(fmt::Error);
    }
    let len = bytes.len() + text.len();
    if len > bytes.capacity() {
        let cap = len.max(bytes.capacity().saturating_mul(2)).max(8);
        let mut replacement = Vec::new();
        replacement.try_reserve_exact(cap).map_err(|_| fmt::Error)?;
        replacement.extend_from_slice(bytes);
        scrub_suffix(bytes, 0);
        *bytes = replacement;
    }
    bytes.extend_from_slice(text.as_bytes());
    Ok(())
}

/// Text bytes retained by a leaf so identical values can reuse their shaped geometry.
#[derive(Debug, Default)]
pub struct CachedLeafText {
    text: Option<String>,
}

impl CachedLeafText {
    /// Preallocates the leaf's byte buffer, when memory is available.
    pub fn with_capacity(capacity: usize) -> Self {
        let mut text = String::new();
        let _ = text.try_reserve_exact(capacity);
        Self { text: Some(text) }
    }

    /// Returns the current cached UTF-8 bytes.
    pub fn as_bytes(&self) -> &[u8] {
        self.as_str().as_bytes()
    }

    /// Borrows the retained text without copying or revalidating its UTF-8 bytes.
    pub fn as_str(&self) -> &str {
        self.text.as_deref().unwrap_or_default()
    }

    pub(crate) fn retained(&self) -> Option<&str> {
        self.text.as_deref()
    }

    /// Reuses the buffer to store new text. Returns `true` when the bytes changed.
    /// If capacity cannot grow, the existing text is retained.
    pub fn update_if_changed(&mut self, next: &str) -> bool {
        if self.as_str() == next {
            return false;
        }
        self.store(next)
    }

    pub(crate) fn store(&mut self, next: &str) -> bool {
        if let Some(existing) = &mut self.text {
            if next.len() <= existing.capacity() {
                existing.zeroize();
                existing.push_str(next);
                return true;
            }
            let mut replacement = String::new();
            if replacement.try_reserve_exact(next.len()).is_err() {
                return false;
            }
            replacement.push_str(next);
            let old = std::mem::replace(existing, replacement);
            zeroize_owned_string(old);
            return true;
        }
        let mut replacement = String::new();
        if replacement.try_reserve_exact(next.len()).is_err() {
            return false;
        }
        replacement.push_str(next);
        self.text = Some(replacement);
        true
    }
}

fn zeroize_owned_string(text: String) {
    let mut bytes = text.into_bytes();
    let cap = bytes.capacity();
    bytes.resize(cap, 0);
    bytes.as_mut_slice().zeroize();
}

/// Owned temporary UTF-8 buffer whose full heap capacity (`0..capacity()`) is
/// zeroized on drop and before any growth reallocation.
#[derive(Default)]
pub struct SecretScratch(String);

impl SecretScratch {
    /// Creates an empty scratch buffer with at least `capacity` bytes reserved.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self(String::with_capacity(capacity))
    }

    /// Creates a scratch buffer initialized with a copy of `text`.
    #[must_use]
    pub fn from_slice(text: &str) -> Self {
        let mut out = Self::with_capacity(text.len());
        out.push_str(text);
        out
    }

    /// Appends one Unicode scalar value, scrubbing any replaced allocation if it grows.
    pub fn push(&mut self, ch: char) {
        let mut encoded = [0u8; 4];
        self.push_str(ch.encode_utf8(&mut encoded));
    }

    /// Appends a string slice, scrubbing any replaced allocation if it grows.
    pub fn push_str(&mut self, text: &str) {
        if self.0.len().saturating_add(text.len()) > self.0.capacity() {
            let mut replacement =
                String::with_capacity(self.0.len().saturating_add(text.len()).max(16));
            replacement.push_str(&self.0);
            replacement.push_str(text);
            let old = std::mem::replace(&mut self.0, replacement);
            zeroize_owned_string(old);
        } else {
            self.0.push_str(text);
        }
    }

    /// Returns the buffered text slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl std::ops::Deref for SecretScratch {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.0.as_str()
    }
}

impl std::fmt::Debug for SecretScratch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretScratch([REDACTED])")
    }
}

impl Drop for SecretScratch {
    fn drop(&mut self) {
        let owned = std::mem::take(&mut self.0);
        zeroize_owned_string(owned);
    }
}

impl Drop for CachedLeafText {
    fn drop(&mut self) {
        if let Some(text) = self.text.take() {
            zeroize_owned_string(text);
        }
    }
}
