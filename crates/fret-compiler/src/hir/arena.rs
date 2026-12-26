use std::{
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
    num::NonZeroU32,
};

/// Index space exhausted, invalid range, or a failed allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArenaError;

/// A dense, body-local index. Use a qualified reference across owners.
#[repr(transparent)]
pub struct Handle<T>(NonZeroU32, PhantomData<fn() -> T>);

impl<T> Handle<T> {
    pub(super) fn new(index: usize) -> Option<Self> {
        Some(Self(
            NonZeroU32::new(u32::try_from(index).ok()?.checked_add(1)?)?,
            PhantomData,
        ))
    }
    /// Zero-based index for parallel side tables.
    pub fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }
}

/// A checked range in one typed secondary pool.
pub struct Slice<T> {
    start: u32,
    len: u32,
    marker: PhantomData<fn() -> T>,
}
impl<T> Slice<T> {
    pub(super) fn new(start: usize, len: usize) -> Result<Self, ArenaError> {
        let start = u32::try_from(start).map_err(|_| ArenaError)?;
        let len = u32::try_from(len).map_err(|_| ArenaError)?;
        start.checked_add(len).ok_or(ArenaError)?;
        Ok(Self {
            start,
            len,
            marker: PhantomData,
        })
    }
    /// First index in the pool.
    pub fn start(self) -> usize {
        self.start as usize
    }
    /// Length in elements.
    pub fn len(self) -> usize {
        self.len as usize
    }
    /// Whether this range contains no records.
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
    /// Resolve against the corresponding side table.
    pub fn get(self, values: &[T]) -> Option<&[T]> {
        values.get(self.start as usize..self.start.checked_add(self.len)? as usize)
    }
}
impl<T> Default for Slice<T> {
    fn default() -> Self {
        Self {
            start: 0,
            len: 0,
            marker: PhantomData,
        }
    }
}

// Deriving these traits would require T: Copy + Hash and recurse through IR edges.
macro_rules! index_traits {
    ($ty:ident, $($field:tt),+) => {
        impl<T> Copy for $ty<T> {}
        impl<T> Clone for $ty<T> {fn clone(&self)->Self{*self}}
        impl<T> Eq for $ty<T> {}
        impl<T> PartialEq for $ty<T>{fn eq(&self,rhs:&Self)->bool{ $(self.$field == rhs.$field)&&+ }}
        impl<T> PartialOrd for $ty<T>{fn partial_cmp(&self,rhs:&Self)->Option<std::cmp::Ordering>{Some(self.cmp(rhs))}}
        impl<T> Ord for $ty<T>{fn cmp(&self,rhs:&Self)->std::cmp::Ordering{ ($(self.$field,)+).cmp(&($(rhs.$field,)+)) }}
        impl<T> Hash for $ty<T>{fn hash<H:Hasher>(&self,h:&mut H){$(self.$field.hash(h);)+}}
        impl<T> fmt::Debug for $ty<T>{fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result{f.debug_tuple(stringify!($ty))$(.field(&self.$field))+.finish()}}
    }
}
index_traits!(Handle, 0);
index_traits!(Slice, start, len);

/// A validated index paired with the owning arena for cross-body lookups.
#[derive(Debug)]
pub struct Qualified<'a, T> {
    owner: &'a Arena<T>,
    id: Handle<T>,
}

/// Append-only typed storage. Allocation checks both index and byte capacity.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Arena<T> {
    values: Vec<T>,
}
impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self { values: Vec::new() }
    }
}
impl<T> Arena<T> {
    pub(super) fn reserve(&mut self, n: usize) {
        self.values.reserve_exact(n)
    }
    pub(super) fn values_mut(&mut self) -> &mut [T] {
        &mut self.values
    }
    pub(super) fn truncate(&mut self, len: usize) {
        self.values.truncate(len);
    }
    pub(super) fn compact(&mut self) {
        self.values.shrink_to_fit()
    }
    /// Number of initialized entries.
    pub fn len(&self) -> usize {
        self.values.len()
    }
    /// Whether the slab is empty.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    /// Entries in allocation order.
    pub fn values(&self) -> &[T] {
        &self.values
    }
    /// Enumerate valid local indices.
    pub fn iter(&self) -> impl Iterator<Item = (Handle<T>, &T)> {
        self.values
            .iter()
            .enumerate()
            .filter_map(|(i, v)| Some((Handle::new(i)?, v)))
    }
    /// Append one element.
    pub fn alloc(&mut self, value: T) -> Result<Handle<T>, ArenaError> {
        let id = Handle::new(self.len()).ok_or(ArenaError)?;
        self.values.try_reserve(1).map_err(|_| ArenaError)?;
        self.values.push(value);
        Ok(id)
    }
    /// Check and look up a local handle.
    pub fn get(&self, id: Handle<T>) -> Option<&T> {
        self.values.get(id.index())
    }
    /// Bind an index to this arena before passing it across an owner boundary.
    pub fn qualify(&self, id: Handle<T>) -> Option<Qualified<'_, T>> {
        self.get(id)?;
        Some(Qualified { owner: self, id })
    }
    /// Reject a different owner even when the numeric index is in range.
    pub fn resolve(&self, key: &Qualified<'_, T>) -> Option<&T> {
        std::ptr::eq(self, key.owner)
            .then(|| self.get(key.id))
            .flatten()
    }
    /// Check an externally supplied range before making it a local slice.
    pub fn range(&self, start: u32, len: u32) -> Option<Slice<T>> {
        (start.checked_add(len)? as usize <= self.len()).then_some(Slice {
            start,
            len,
            marker: PhantomData,
        })
    }
    /// Look up a local range.
    pub fn slice(&self, range: Slice<T>) -> Option<&[T]> {
        range.get(&self.values)
    }
    /// Append a contiguous run of edges.
    pub fn extend(&mut self, values: &[T]) -> Result<Slice<T>, ArenaError>
    where
        T: Copy,
    {
        let start = u32::try_from(self.len()).map_err(|_| ArenaError)?;
        let len = u32::try_from(values.len()).map_err(|_| ArenaError)?;
        start.checked_add(len).ok_or(ArenaError)?;
        self.values
            .try_reserve(values.len())
            .map_err(|_| ArenaError)?;
        self.values.extend_from_slice(values);
        Ok(Slice {
            start,
            len,
            marker: PhantomData,
        })
    }
}
const _: () = assert!(size_of::<Handle<()>>() == 4);
const _: () = assert!(size_of::<Option<Handle<()>>>() == 4);
const _: () = assert!(size_of::<Slice<()>>() == 8);
