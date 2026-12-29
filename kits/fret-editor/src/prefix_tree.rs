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
        self.update(key, |_| value);
    }
    /// Single-descent insert, in-place update, or removal.
    pub fn update(&mut self, key: K, f: impl FnOnce(Option<V>) -> Option<V>) {
        self.edit_with(key, f);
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
    fn edit_with(&mut self, key: K, f: impl FnOnce(Option<V>) -> Option<V>) {
        // Insertions can precede a lazily shifted subtree. Normalize before comparing keys.
        self.push_bias();
        match &mut self.items {
            Leaf(v) => match v.binary_search_by_key(&key, |e| e.0) {
                Ok(i) => match f(Some(v[i].1.clone())) {
                    Some(x) => v[i].1 = x,
                    None => {
                        v.remove(i);
                    }
                },
                Err(i) => match f(None) {
                    Some(x) => v.insert(i, (key, x)),
                    None => return,
                },
            },
            Branch(v) => {
                let i = v
                    .partition_point(|c| c.high.unwrap() < key)
                    .min(v.len() - 1);
                v[i].edit_with(key, f);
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
    /// Seek once to the first key `>= start`, accumulating the exact prefix sum
    /// of all keys `< start` with zero heap allocations.
    pub fn cursor_from(&self, start: K) -> Cursor<'_, K, V, N> {
        Cursor::new(self, start)
    }
}

/// Zero-allocation forward cursor over a [`Tree`] starting at a sought key.
pub(crate) struct Cursor<'a, K, V, const N: usize> {
    parents: [&'a Tree<K, V, N>; 32],
    indices: [u8; 32],
    depth: usize,
    node: &'a Tree<K, V, N>,
    index: usize,
    bias: isize,
    sum_before: [f64; N],
    inspected: usize,
    done: bool,
}

impl<'a, K: Key, V: Weight<N>, const N: usize> Cursor<'a, K, V, N> {
    fn new(root: &'a Tree<K, V, N>, start: K) -> Self {
        let mut cursor = Self {
            parents: [root; 32],
            indices: [0; 32],
            depth: 0,
            node: root,
            index: 0,
            bias: root.bias,
            sum_before: [0.; N],
            inspected: 0,
            done: root.is_empty(),
        };
        if cursor.done {
            return cursor;
        }
        loop {
            match &cursor.node.items {
                Leaf(v) => {
                    while cursor.index < v.len() {
                        cursor.inspected += 1;
                        let k = v[cursor.index].0.shifted(cursor.bias);
                        if k < start {
                            cursor.sum_before = add(cursor.sum_before, v[cursor.index].1.weight());
                            cursor.index += 1;
                        } else {
                            return cursor;
                        }
                    }
                    cursor.advance_to_next_leaf();
                    return cursor;
                }
                Branch(v) => {
                    let mut descended = false;
                    while cursor.index < v.len() {
                        let c = &v[cursor.index];
                        cursor.index += 1;
                        if c.high.unwrap().shifted(cursor.bias) < start {
                            cursor.sum_before = add(cursor.sum_before, c.total);
                            continue;
                        }
                        cursor.parents[cursor.depth] = cursor.node;
                        cursor.indices[cursor.depth] = cursor.index as u8;
                        cursor.depth += 1;
                        cursor.node = c;
                        cursor.index = 0;
                        cursor.bias += c.bias;
                        descended = true;
                        break;
                    }
                    if !descended {
                        cursor.done = true;
                        return cursor;
                    }
                }
            }
        }
    }

    fn advance_to_next_leaf(&mut self) {
        loop {
            if self.depth == 0 {
                self.done = true;
                return;
            }
            self.depth -= 1;
            self.bias -= self.node.bias;
            self.node = self.parents[self.depth];
            self.index = usize::from(self.indices[self.depth]);
            if let Branch(v) = &self.node.items
                && self.index < v.len()
            {
                let c = &v[self.index];
                self.index += 1;
                self.parents[self.depth] = self.node;
                self.indices[self.depth] = self.index as u8;
                self.depth += 1;
                self.node = c;
                self.index = 0;
                self.bias += c.bias;
                while let Branch(children) = &self.node.items {
                    if children.is_empty() {
                        self.done = true;
                        return;
                    }
                    let first = &children[0];
                    self.parents[self.depth] = self.node;
                    self.indices[self.depth] = 1;
                    self.depth += 1;
                    self.node = first;
                    self.index = 0;
                    self.bias += first.bias;
                }
                if let Leaf(v) = &self.node.items
                    && !v.is_empty()
                {
                    return;
                }
            }
        }
    }

    pub fn sum_before(&self) -> [f64; N] {
        self.sum_before
    }

    #[cfg(test)]
    pub fn inspected(&self) -> usize {
        self.inspected
    }

    pub fn peek_key(&self) -> Option<K> {
        if self.done {
            return None;
        }
        match &self.node.items {
            Leaf(v) => v.get(self.index).map(|(k, _)| k.shifted(self.bias)),
            Branch(_) => None,
        }
    }

    pub fn next_entry(&mut self) -> Option<(K, &'a V)> {
        if self.done {
            return None;
        }
        let Leaf(v) = &self.node.items else {
            self.done = true;
            return None;
        };
        if self.index >= v.len() {
            self.advance_to_next_leaf();
            if self.done {
                return None;
            }
        }
        let Leaf(v) = &self.node.items else {
            self.done = true;
            return None;
        };
        let (k, val) = &v[self.index];
        let key = k.shifted(self.bias);
        self.index += 1;
        self.inspected += 1;
        if self.index >= v.len() {
            self.advance_to_next_leaf();
        }
        Some((key, val))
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
