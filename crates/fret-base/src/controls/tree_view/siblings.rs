//! Batch-local rank index. Keep erases as a set until the first positional
//! edit. Each original list is partitioned once and drained once. Alternating
//! insertion ranks only traverse counts and touch one fixed-size leaf.
use super::{FxHashMap, FxHashSet, SmallVec};

const WIDTH: usize = 15;
const DEAD: usize = usize::MAX;

type Items = SmallVec<[usize; WIDTH + 1]>;

#[derive(Debug)]
struct Block {
    parent: Option<usize>,
    count: usize,
    leaf: bool,
    // Row indices in leaves, block indices in branches.
    items: Items,
}

#[derive(Debug, Default)]
pub(super) struct Siblings {
    removed: FxHashSet<usize>,
    location: FxHashMap<usize, (usize, usize)>,
    blocks: Vec<Block>,
    root: usize,
}

impl Siblings {
    pub(super) fn len(&self, original: &[usize]) -> usize {
        if self.blocks.is_empty() {
            original.len() - self.removed.len()
        } else {
            self.location.len()
        }
    }

    pub(super) fn remove(&mut self, row: usize) {
        if self.blocks.is_empty() {
            self.removed.insert(row);
            return;
        }
        let (leaf, slot) = self.location.remove(&row).unwrap();
        self.blocks[leaf].items[slot] = DEAD;
        let mut block = Some(leaf);
        while let Some(i) = block {
            self.blocks[i].count -= 1;
            block = self.blocks[i].parent;
        }
    }

    fn add(&mut self, items: Items, leaf: bool, visits: &mut usize) -> usize {
        let id = self.blocks.len();
        let count = if leaf {
            *visits += items.len();
            for (slot, &row) in items.iter().enumerate() {
                self.location.insert(row, (id, slot));
            }
            items.len()
        } else {
            let mut count = 0;
            for &child in &items {
                self.blocks[child].parent = Some(id);
                count += self.blocks[child].count;
            }
            count
        };
        self.blocks.push(Block {
            parent: None,
            count,
            leaf,
            items,
        });
        id
    }

    fn build(&mut self, original: &[usize], visits: &mut usize) {
        *visits += original.len();
        let mut leaf = Items::new();
        for &row in original {
            if !self.removed.contains(&row) {
                leaf.push(row);
                if leaf.len() == WIDTH {
                    self.add(std::mem::take(&mut leaf), true, visits);
                }
            }
        }
        if !leaf.is_empty() || self.blocks.is_empty() {
            self.add(leaf, true, visits);
        }
        let mut start = 0;
        while self.blocks.len() - start > 1 {
            let end = self.blocks.len();
            for first in (start..end).step_by(WIDTH) {
                self.add((first..(first + WIDTH).min(end)).collect(), false, visits);
            }
            start = end;
        }
        self.root = start;
    }

    pub(super) fn insert(&mut self, original: &[usize], mut rank: usize, row: usize) -> usize {
        let mut visits = 0;
        if self.blocks.is_empty() {
            self.build(original, &mut visits);
        }
        let mut id = self.root;
        while !self.blocks[id].leaf {
            self.blocks[id].count += 1;
            id = *self.blocks[id]
                .items
                .iter()
                .find(|&&child| {
                    let n = self.blocks[child].count;
                    if rank <= n {
                        true
                    } else {
                        rank -= n;
                        false
                    }
                })
                .unwrap();
        }
        let block = &mut self.blocks[id];
        visits += block.items.len();
        block.items.retain(|&mut i| i != DEAD);
        block.items.insert(rank, row);
        block.count += 1;
        // Only the retained half needs new locations here. add() indexes the split half.
        let kept = if block.count > WIDTH {
            WIDTH.div_ceil(2)
        } else {
            block.count
        };
        visits += kept;
        for (slot, &i) in block.items[..kept].iter().enumerate() {
            self.location.insert(i, (id, slot));
        }
        while self.blocks[id].items.len() > WIDTH {
            let leaf = self.blocks[id].leaf;
            let tail = self.blocks[id].items.drain(WIDTH.div_ceil(2)..).collect();
            let right = self.add(tail, leaf, &mut visits);
            self.blocks[id].count -= self.blocks[right].count;
            let Some(parent) = self.blocks[id].parent else {
                self.root = self.add(Items::from_slice(&[id, right]), false, &mut visits);
                break;
            };
            self.blocks[right].parent = Some(parent);
            let items = &mut self.blocks[parent].items;
            let at = items.iter().position(|&child| child == id).unwrap();
            items.insert(at + 1, right);
            id = parent;
        }
        visits
    }

    pub(super) fn drain(self, original: &[usize], out: &mut Vec<usize>) -> usize {
        if self.blocks.is_empty() {
            out.extend(
                original
                    .iter()
                    .copied()
                    .filter(|i| !self.removed.contains(i)),
            );
            return original.len();
        }
        out.reserve(self.location.len());
        let mut visits = 0;
        let mut stack = SmallVec::<[usize; 32]>::from_slice(&[self.root]);
        while let Some(id) = stack.pop() {
            let block = &self.blocks[id];
            if block.leaf {
                visits += block.items.len();
                out.extend(block.items.iter().copied().filter(|&i| i != DEAD));
            } else {
                stack.extend(block.items.iter().rev().copied());
            }
        }
        visits
    }
}
