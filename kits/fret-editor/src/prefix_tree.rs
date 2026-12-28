//! B+ tree shared by sparse row overrides and vertically ordered reservations.
//! A branch stores summaries on its children. Splits, redistribution and joins
//! touch only the search path and one sibling. Row suffix shifts are lazy.
const CAP: usize = 16;
pub(crate) trait Key: Copy + Ord {
    fn shifted(self, by: isize) -> Self;
}
impl Key for usize {
    fn shifted(self, by: isize) -> Self {
        self.wrapping_add_signed(by)
    }
}
pub(crate) trait Weight<const N: usize>: Clone {
    fn weight(&self) -> [f64; N];
}
fn add<const N: usize>(a: [f64; N], b: [f64; N]) -> [f64; N] {
    std::array::from_fn(|i| a[i] + b[i])
}
#[derive(Clone, Debug)]
enum Items<K, V, const N: usize> {
    Leaf(Vec<(K, V)>),
    Branch(Vec<Tree<K, V, N>>),
}
use Items::*;
#[derive(Clone, Debug)]
pub(crate) struct Tree<K, V, const N: usize> {
    items: Items<K, V, N>,
    high: Option<K>,
    bias: isize,
    pub total: [f64; N],
}
impl<K, V, const N: usize> Default for Tree<K, V, N> {
    fn default() -> Self {
        Self {
            items: Leaf(Vec::new()),
            high: None,
            bias: 0,
            total: [0.; N],
        }
    }
}
impl<K: Key, V: Weight<N>, const N: usize> Tree<K, V, N> {
    fn len(&self) -> usize {
        match &self.items {
            Leaf(v) => v.len(),
            Branch(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.high.is_none()
    }
    fn node(items: Items<K, V, N>) -> Self {
        let mut tree = Self {
            items,
            ..Self::default()
        };
        tree.refresh();
        tree
    }
    fn refresh(&mut self) {
        let (high, total) = match &self.items {
            Leaf(v) => (
                v.last().map(|e| e.0),
                v.iter().fold([0.; N], |s, e| add(s, e.1.weight())),
            ),
            Branch(v) => (
                v.last().and_then(|c| c.high),
                v.iter().fold([0.; N], |s, c| add(s, c.total)),
            ),
        };
        self.high = high.map(|k| k.shifted(self.bias));
        self.total = total;
    }
    fn split(&mut self, at: usize) -> Self {
        let mut other = Self {
            bias: self.bias,
            items: match &mut self.items {
                Leaf(v) => Leaf(v.split_off(at)),
                Branch(v) => Branch(v.split_off(at)),
            },
            ..Self::default()
        };
        self.refresh();
        other.refresh();
        other
    }
    fn push_bias(&mut self) {
        let by = std::mem::take(&mut self.bias);
        if by == 0 {
            return;
        }
        match &mut self.items {
            Leaf(v) => {
                for (k, _) in v {
                    *k = k.shifted(by)
                }
            }
            Branch(v) => {
                for c in v {
                    c.shift(by)
                }
            }
        }
    }
    fn shift(&mut self, by: isize) {
        self.bias += by;
        self.high = self.high.map(|k| k.shifted(by))
    }
    fn merge(&mut self, mut right: Self) {
        self.push_bias();
        right.push_bias();
        match (&mut self.items, right.items) {
            (Leaf(a), Leaf(b)) => a.extend(b),
            (Branch(a), Branch(b)) => a.extend(b),
            _ => unreachable!(),
        }
        self.refresh();
    }
    pub fn set(&mut self, key: K, value: Option<V>) {
        self.edit(key, value);
        if self.len() > CAP {
            let right = self.split(CAP / 2);
            let left = std::mem::take(self);
            *self = Self::node(Branch(vec![left, right]));
        }
        if let Branch(v) = &mut self.items
            && v.len() == 1
        {
            let mut root = v.pop().unwrap();
            root.shift(self.bias);
            *self = root;
        }
    }
    fn edit(&mut self, key: K, value: Option<V>) {
        // Insertions can precede a lazily shifted subtree. Normalize before comparing keys.
        self.push_bias();
        match &mut self.items {
            Leaf(v) => match (v.binary_search_by_key(&key, |e| e.0), value) {
                (Ok(i), Some(x)) => v[i].1 = x,
                (Ok(i), None) => {
                    v.remove(i);
                }
                (Err(i), Some(x)) => v.insert(i, (key, x)),
                _ => return,
            },
            Branch(v) => {
                let i = v
                    .partition_point(|c| c.high.unwrap() < key)
                    .min(v.len() - 1);
                v[i].edit(key, value);
                let mut j = i;
                // Leave slack after a split so one deletion cannot immediately undo it.
                if v[i].len() < CAP / 4 {
                    j = i.saturating_sub(1);
                    let right = v.remove(j + 1);
                    v[j].merge(right);
                }
                if v[j].len() > CAP {
                    let n = v[j].len() / 2;
                    let right = v[j].split(n);
                    v.insert(j + 1, right);
                }
            }
        }
        self.refresh();
    }
    /// Skip complete subtrees by inclusive upper key and cumulative weight,
    /// then stream consecutive records with their exclusive prefix until stopped.
    pub fn visit(
        &self,
        skip: impl FnMut(K, [f64; N]) -> bool,
        visit: impl FnMut(K, V, [f64; N]) -> bool,
    ) -> [f64; N] {
        self.scan(skip, visit).0
    }
    /// Include skipped records of the boundary leaf and the stop record in the
    /// inspection count. Branch summaries do not inspect individual values.
    pub fn scan(
        &self,
        mut skip: impl FnMut(K, [f64; N]) -> bool,
        mut visit: impl FnMut(K, V, [f64; N]) -> bool,
    ) -> ([f64; N], usize) {
        // Minimum fanout four beyond the root. Even a 64-bit address space
        // cannot hold a deeper tree.
        const DEPTH: usize = 32;
        let mut parents = [self; DEPTH];
        let mut indices = [0u8; DEPTH];
        let mut depth = 0;
        let mut node = self;
        let mut index = 0;
        let mut sum = [0.; N];
        let mut bias = node.bias;
        let mut inspected = 0;
        'walk: loop {
            match &node.items {
                Leaf(v) => {
                    for (k, x) in v {
                        inspected += 1;
                        let k = k.shifted(bias);
                        let end = add(sum, x.weight());
                        if !skip(k, end) && !visit(k, x.clone(), sum) {
                            break 'walk;
                        }
                        sum = end;
                    }
                }
                Branch(v) => {
                    while let Some(c) = v.get(index) {
                        index += 1;
                        let end = add(sum, c.total);
                        if skip(c.high.unwrap().shifted(bias), end) {
                            sum = end;
                            continue;
                        }
                        parents[depth] = node;
                        indices[depth] = index as u8;
                        depth += 1;
                        node = c;
                        index = 0;
                        bias += node.bias;
                        continue 'walk;
                    }
                }
            }
            if depth == 0 {
                break;
            }
            depth -= 1;
            bias -= node.bias;
            node = parents[depth];
            index = usize::from(indices[depth]);
        }
        (sum, inspected)
    }
    pub fn get(&self, key: K) -> Option<V> {
        let mut result = None;
        self.visit(
            |k, _| k < key,
            |k, v, _| {
                result = (k == key).then_some(v);
                false
            },
        );
        result
    }
}
impl<V: Weight<N>, const N: usize> Tree<usize, V, N> {
    /// Caller has already removed any rows the shifted suffix would overlap.
    pub fn shift_suffix(&mut self, start: usize, by: isize) {
        if by == 0 || self.high.is_none_or(|k| k < start) {
            return;
        }
        self.push_bias();
        match &mut self.items {
            Leaf(v) => {
                for (k, _) in v {
                    if *k >= start {
                        *k = k.shifted(by)
                    }
                }
            }
            Branch(v) => {
                let i = v.partition_point(|c| c.high.unwrap() < start);
                v[i].shift_suffix(start, by);
                for c in &mut v[i + 1..] {
                    c.shift(by)
                }
            }
        }
        self.refresh();
    }
}
