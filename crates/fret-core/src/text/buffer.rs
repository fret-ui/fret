use std::{
    fmt,
    ops::{Deref, Range},
    sync::Arc,
};

use smol_str::SmolStr;
use zeroize::Zeroize;

const INLINE_BYTES: usize = 24;

/// Copy-on-write UTF-8. Public selection state can borrow the node's immutable allocation.
#[derive(Clone)]
pub(super) struct EditBuffer(Storage);

#[derive(Clone)]
enum Storage {
    Inline(InlineText),
    Heap(Arc<ScrubbedHeap>),
    Shared(SmolStr),
}

#[derive(Clone, Default)]
struct InlineText {
    bytes: [u8; INLINE_BYTES],
    len: u8,
}

impl InlineText {
    fn scrub(&mut self) {
        self.bytes.zeroize();
        self.len = 0;
    }
}

impl Drop for InlineText {
    fn drop(&mut self) {
        self.scrub();
    }
}

struct ScrubbedHeap(String);

impl ScrubbedHeap {
    fn replace(&mut self, range: Range<usize>, text: &str) {
        let old_len = self.0.len();
        self.0.replace_range(range, text);
        let len = self.0.len();
        if len < old_len {
            // The suffix moved left. Volatile-scrub the vacated bytes in place without reallocating.
            let mut bytes = std::mem::take(&mut self.0).into_bytes();
            bytes.resize(old_len, 0);
            bytes[len..old_len].zeroize();
            bytes.truncate(len);
            if let Ok(restored) = String::from_utf8(bytes) {
                self.0 = restored;
            }
        }
    }

    fn take_scrubbed(&mut self) -> Vec<u8> {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        let len = bytes.len();
        let cap = bytes.capacity();
        bytes.resize(cap, 0);
        bytes.as_mut_slice().zeroize();
        #[cfg(test)]
        tests::observe_erasure(&bytes);
        bytes.truncate(len);
        bytes
    }
}

impl Drop for ScrubbedHeap {
    fn drop(&mut self) {
        self.take_scrubbed();
    }
}

impl EditBuffer {
    pub(super) fn as_str(&self) -> &str {
        match &self.0 {
            Storage::Inline(text) => {
                str::from_utf8(&text.bytes[..usize::from(text.len)]).unwrap_or_default()
            }
            Storage::Heap(text) => &text.0,
            Storage::Shared(text) => text.as_str(),
        }
    }

    pub(super) fn shared(text: SmolStr) -> Self {
        if text.len() <= INLINE_BYTES {
            Self::from(text.as_str())
        } else {
            Self(Storage::Shared(text))
        }
    }

    pub(super) fn protect(&mut self) {
        if let Storage::Shared(text) = &self.0 {
            *self = Self::from(text.as_str());
        }
    }

    pub(super) fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        let Some(previous) = self.as_str().get(range.clone()) else {
            return false;
        };
        if previous == text {
            return false;
        }
        let len = self.len() - range.len() + text.len();
        let mut capacity = len;
        match &mut self.0 {
            Storage::Inline(inline) if len <= INLINE_BYTES => {
                let end = range.start + text.len();
                inline
                    .bytes
                    .copy_within(range.end..usize::from(inline.len), end);
                inline.bytes[range.start..end].copy_from_slice(text.as_bytes());
                inline.bytes[len..].zeroize();
                inline.len = len as u8;
                return true;
            }
            Storage::Heap(heap) if len > INLINE_BYTES => {
                if let Some(heap) = Arc::get_mut(heap) {
                    if len <= heap.0.capacity() {
                        heap.replace(range, text);
                        return true;
                    }
                    // Grow separately so the previous allocation is scrubbed on Drop.
                    capacity = len.max(heap.0.capacity().saturating_mul(2));
                }
            }
            _ => {}
        }
        let old = self.as_str();
        *self = Self::from_parts(
            [&old[..range.start], text, &old[range.end..]],
            len,
            capacity,
        );
        true
    }

    pub(super) fn append(&mut self, text: &str) {
        let end = self.len();
        self.replace(end..end, text);
    }

    pub(super) fn prepend(&mut self, text: &str) {
        self.replace(0..0, text);
    }

    fn from_parts<const N: usize>(parts: [&str; N], len: usize, capacity: usize) -> Self {
        if len <= INLINE_BYTES {
            let mut inline = InlineText::default();
            let mut start = 0;
            for part in parts {
                let end = start + part.len();
                inline.bytes[start..end].copy_from_slice(part.as_bytes());
                start = end;
            }
            inline.len = len as u8;
            Self(Storage::Inline(inline))
        } else {
            let mut heap = String::with_capacity(capacity);
            for part in parts {
                heap.push_str(part);
            }
            Self(Storage::Heap(Arc::new(ScrubbedHeap(heap))))
        }
    }
}

impl Default for EditBuffer {
    fn default() -> Self {
        Self(Storage::Inline(InlineText::default()))
    }
}

impl From<&str> for EditBuffer {
    fn from(text: &str) -> Self {
        Self::from_parts([text], text.len(), text.len())
    }
}

impl PartialEq for EditBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for EditBuffer {}

impl Deref for EditBuffer {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Debug for EditBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<editor text>")
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static WATCHED: Cell<Option<(*const u8, bool)>> = const { Cell::new(None) };
    }

    pub(super) fn observe_erasure(bytes: &[u8]) {
        WATCHED.with(|watched| {
            if let Some((address, _)) = watched.get()
                && bytes.as_ptr() == address
            {
                watched.set(Some((address, bytes.iter().all(|&byte| byte == 0))));
            }
        });
    }

    pub(in crate::text) fn assert_erased(address: *const u8, release: impl FnOnce()) {
        WATCHED.with(|watched| {
            assert!(watched.replace(Some((address, false))).is_none());
            release();
            assert_eq!(watched.take(), Some((address, true)));
        });
    }

    #[test]
    fn scrubbing_overwrites_all_initialized_utf8_bytes_in_place() {
        let mut buffer = EditBuffer::from("é🔒");
        buffer.prepend("漢");
        buffer.append("a");
        let Storage::Inline(inline) = &mut buffer.0 else {
            panic!("short text should be inline");
        };
        let original = inline.bytes.as_ptr();
        assert_eq!(
            &inline.bytes[..usize::from(inline.len)],
            "漢é🔒a".as_bytes()
        );
        inline.scrub();
        assert_eq!(inline.bytes.as_ptr(), original);
        assert_eq!(inline.bytes, [0; INLINE_BYTES]);
        assert!(buffer.is_empty());
    }

    #[test]
    fn inline_clone_and_utf8_replacement_allocate_nothing_at_the_capacity_boundary() {
        let allocations = allocation_counter::measure(|| {
            let mut value = EditBuffer::from("🦀🦀🦀🦀🦀🦀");
            let original = value.clone();
            assert_eq!(value.len(), INLINE_BYTES);
            assert!(value.replace(4..8, "é"));
            assert!(!value.replace(5..7, "invalid boundary"));
            assert_eq!(value.as_str(), "🦀é🦀🦀🦀🦀");
            assert_eq!(original.as_str(), "🦀🦀🦀🦀🦀🦀");
        });
        assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
    }

    #[test]
    fn unique_heap_reuses_capacity_and_scrubs_its_allocation() {
        let mut buffer = EditBuffer::from("a long draft with multibyte text: 漢é🔒");
        let original = buffer.as_ptr();
        let allocations = allocation_counter::measure(|| {
            let range = buffer.len() - "漢é🔒".len()..buffer.len();
            assert!(buffer.replace(range, "à"));
        });
        assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
        assert_eq!(buffer.as_ptr(), original);
        let Storage::Heap(heap) = &mut buffer.0 else {
            panic!("long text should be on the heap");
        };
        let cleared = Arc::get_mut(heap).unwrap().take_scrubbed();
        assert_eq!(cleared.as_ptr(), original);
        assert_eq!(
            cleared,
            vec![0; "a long draft with multibyte text: à".len()]
        );
        assert!(buffer.is_empty());
    }

    #[test]
    fn shared_source_and_heap_clones_copy_only_on_write() {
        let original = SmolStr::new("a text value longer than the inline storage");
        let mut selection = EditBuffer::shared(original.clone());
        assert_eq!(selection.as_ptr(), original.as_ptr());
        selection.protect();
        assert_ne!(selection.as_ptr(), original.as_ptr());
        let stored = selection.clone();
        assert_eq!(stored.as_ptr(), selection.as_ptr());
        assert!(selection.replace(0..1, "A"));
        assert_ne!(stored.as_ptr(), selection.as_ptr());
        assert_eq!(stored.as_str(), original.as_str());
    }
}
