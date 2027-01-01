//! Stable ordinals for mounted frames and nodes. Pages never move live records.
//! Dense builds append in preorder. Keyed updates reuse vacancies, preserving
//! the ordinals held by dependency edges and prepared event routes.
use std::ops::{Index, IndexMut, Range};

const PAGE: usize = 32;

pub(super) struct Slots<T> {
    pages: Vec<Vec<Option<T>>>,
    high: usize,
    vacant: usize,
}

impl<T> Default for Slots<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            high: 0,
            vacant: 0,
        }
    }
}
impl<T> Slots<T> {
    pub(super) fn is_empty(&self) -> bool {
        self.live_len() == 0
    }
    // Upper bound for indices, including unoccupied slots.
    pub(super) fn len(&self) -> usize {
        self.high
    }
    pub(super) fn live_len(&self) -> usize {
        self.high - self.vacant
    }
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(super) fn first(&self) -> Option<&T> {
        self.get(0)
    }
    pub(super) fn get(&self, index: usize) -> Option<&T> {
        self.pages.get(index / PAGE)?.get(index % PAGE)?.as_ref()
    }
    pub(super) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.pages
            .get_mut(index / PAGE)?
            .get_mut(index % PAGE)?
            .as_mut()
    }
    pub(super) fn push(&mut self, value: T) {
        if self.high.is_multiple_of(PAGE) {
            self.pages.push(Vec::with_capacity(PAGE));
        }
        self.pages[self.high / PAGE].push(Some(value));
        self.high += 1;
    }
    // Each loop owns its free lists. A whole row is returned in reverse
    // order, so its parent's ordinal precedes each child's even when other
    // loops with different row shapes are growing and shrinking.
    pub(super) fn upcoming(&self, free: impl Iterator<Item = usize>, count: usize) -> Vec<usize> {
        free.chain(self.high..).take(count).collect()
    }
    pub(super) fn insert(&mut self, free: &mut Vec<usize>, value: T) -> usize {
        if let Some(i) = free.pop() {
            self.put(i, value);
            i
        } else {
            let i = self.high;
            self.push(value);
            i
        }
    }
    // Undo in reverse claim order. Appended slots must not become private
    // vacancies of a failed edit and consume another loop's ordinal budget.
    pub(super) fn undo_insert(&mut self, free: &mut Vec<usize>, index: usize, prior_len: usize) {
        if index < prior_len {
            self.remove(free, index);
        } else {
            debug_assert_eq!(index + 1, self.high);
            self.high -= 1;
            self.pages[index / PAGE].pop();
            if self.high.is_multiple_of(PAGE) {
                self.pages.pop();
            }
        }
    }
    pub(super) fn put(&mut self, index: usize, value: T) {
        if index == self.high {
            self.push(value);
        } else {
            let page = &mut self.pages[index / PAGE];
            if page.is_empty() {
                page.resize_with(PAGE, || None);
            }
            assert!(page[index % PAGE].replace(value).is_none());
            self.vacant -= 1;
        }
    }
    // A large scope replacement can leave entire pages vacant between live
    // records. Keep every ordinal and free list intact. The partial append
    // page must stay resident so push and undo_insert retain their offsets.
    pub(super) fn release_empty_pages(&mut self, free: &[usize]) {
        for &index in free {
            if index.is_multiple_of(PAGE) {
                let page = &mut self.pages[index / PAGE];
                if page.len() == PAGE && page.iter().all(Option::is_none) {
                    *page = Vec::new();
                }
            }
        }
    }
    #[cfg(all(test, feature = "source"))]
    pub(super) fn idle_page_capacities(&self) -> impl Iterator<Item = usize> + '_ {
        self.pages
            .iter()
            .take(self.high / PAGE)
            .filter(|page| page.iter().all(Option::is_none))
            .map(Vec::capacity)
    }
    pub(super) fn remove(&mut self, free: &mut Vec<usize>, i: usize) {
        assert!(
            self.pages[i / PAGE][i % PAGE].take().is_some(),
            "vacant slot"
        );
        self.vacant += 1;
        free.push(i);
    }
    pub(super) fn indexed(&self) -> impl DoubleEndedIterator<Item = (usize, &T)> + Clone {
        self.pages.iter().enumerate().flat_map(|(page, slots)| {
            slots
                .iter()
                .enumerate()
                .filter_map(move |(offset, value)| Some((page * PAGE + offset, value.as_ref()?)))
        })
    }
    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + Clone {
        self.pages.iter().flatten().flatten()
    }
    pub(super) fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut T> {
        self.pages.iter_mut().flatten().flatten()
    }
    pub(super) fn range(&self, range: Range<usize>) -> impl DoubleEndedIterator<Item = &T> + Clone {
        range.map(|index| &self[index])
    }
}
impl<T> Index<usize> for Slots<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        &self.pages[i / PAGE][i % PAGE].as_slice()[0]
    }
}
impl<T> IndexMut<usize> for Slots<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.pages[i / PAGE][i % PAGE].as_mut_slice()[0]
    }
}
impl<T> IntoIterator for Slots<T> {
    type Item = T;
    type IntoIter = std::iter::Flatten<std::iter::Flatten<std::vec::IntoIter<Vec<Option<T>>>>>;
    fn into_iter(self) -> Self::IntoIter {
        self.pages.into_iter().flatten().flatten()
    }
}
impl<T> Extend<T> for Slots<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        for item in iter {
            self.push(item);
        }
    }
}

#[test]
fn vacant_pages_reopen_without_moving_survivors_or_the_append_cursor() {
    let mut slots = Slots::default();
    slots.extend(0..3 * PAGE + 1);
    let survivor = std::ptr::from_ref(&slots[2 * PAGE]);
    let mut free = Vec::new();
    for i in (PAGE..2 * PAGE).chain([0, 3 * PAGE]) {
        slots.remove(&mut free, i);
    }
    slots.release_empty_pages(&free);
    assert_eq!(slots.pages[1].capacity(), 0);
    assert_eq!(slots.indexed().count(), slots.live_len());
    slots.push(3 * PAGE + 1);
    while let Some(&i) = free.last() {
        assert_eq!(slots.insert(&mut free, i), i);
    }
    assert_eq!(survivor, std::ptr::from_ref(&slots[2 * PAGE]));
    assert!(slots.iter().copied().eq(0..3 * PAGE + 2));
}
