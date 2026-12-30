//! Sparse radix map. Each level consumes four bits of a checked numeric ID.
use super::*;

pub(crate) trait Key: Copy + Eq {
    fn bits(self) -> u64;
}
impl Key for RichBlockId {
    fn bits(self) -> u64 {
        self.get()
    }
}
impl Key for PageId {
    fn bits(self) -> u64 {
        self.get()
    }
}
#[derive(Debug, Clone)]
enum Node<K, V> {
    Item(K, V),
    Fork(Vec<(u8, Arc<Self>)>),
}
#[derive(Debug, Clone)]
pub(crate) struct PersistentMap<K, V>(Option<Arc<Node<K, V>>>);
impl<K, V> Default for PersistentMap<K, V> {
    fn default() -> Self {
        Self(None)
    }
}
impl<K: Key, V: Clone> PersistentMap<K, V> {
    pub fn get(&self, k: K) -> Option<&V> {
        let mut node = self.0.as_deref()?;
        let mut bits = k.bits();
        loop {
            match node {
                Node::Item(key, v) => return (*key == k).then_some(v),
                Node::Fork(edges) => {
                    node = &edges[edges
                        .binary_search_by_key(&((bits & 15) as u8), |e| e.0)
                        .ok()?]
                    .1;
                    bits >>= 4;
                }
            }
        }
    }
    pub fn set(&mut self, k: K, v: V) {
        let Some(root) = &mut self.0 else {
            self.0 = Some(Arc::new(Node::Item(k, v)));
            return;
        };
        let mut node = root;
        let mut shift = 0;
        loop {
            if let Node::Item(key, _) = node.as_ref() {
                if *key == k {
                    *node = Arc::new(Node::Item(k, v));
                    return;
                }
                let old = ((key.bits() >> shift) & 15) as u8;
                *node = Arc::new(Node::Fork(vec![(old, node.clone())]));
            }
            let slot = ((k.bits() >> shift) & 15) as u8;
            let Node::Fork(edges) = Arc::make_mut(node) else {
                unreachable!()
            };
            match edges.binary_search_by_key(&slot, |e| e.0) {
                Ok(i) => node = &mut edges[i].1,
                Err(i) => {
                    edges.insert(i, (slot, Arc::new(Node::Item(k, v))));
                    return;
                }
            }
            shift += 4;
        }
    }
    pub fn remove(&mut self, k: K) {
        if let Some(root) = &mut self.0
            && prune(root, k, k.bits())
        {
            self.0 = None;
        }
    }
}
// At most sixteen forks and one terminal. Return true for an empty branch.
fn prune<K: Key, V: Clone>(node: &mut Arc<Node<K, V>>, k: K, bits: u64) -> bool {
    match Arc::make_mut(node) {
        Node::Item(key, _) => *key == k,
        Node::Fork(edges) => {
            if let Ok(i) = edges.binary_search_by_key(&((bits & 15) as u8), |e| e.0)
                && prune(&mut edges[i].1, k, bits >> 4)
            {
                edges.remove(i);
            }
            if let [(_, child)] = edges.as_slice()
                && matches!(**child, Node::Item(..))
            {
                *node = child.clone();
                return false;
            }
            edges.is_empty()
        }
    }
}
const _: () = assert!(size_of::<(PageId, u64, usize, &mut Arc<Node<PageId, PageId>>)>() <= 40);

#[cfg(test)]
impl<K, V> PersistentMap<K, V> {
    pub fn len(&self) -> usize {
        let mut pending: Vec<_> = self.0.iter().collect();
        let mut total = 0;
        while let Some(node) = pending.pop() {
            match node.as_ref() {
                Node::Item(..) => total += 1,
                Node::Fork(edges) => pending.extend(edges.iter().map(|p| &p.1)),
            }
        }
        total
    }
}

impl PersistentMap<RichBlockId, Arc<BlockNode>> {
    // Two publications of the same logical base have identical keys and radix
    // shape. Path copying leaves every unmodified branch pointer-equal.
    pub fn changed_stamps(
        &self,
        old: &Self,
        mut visit: impl FnMut(RichBlockId, u64) -> Result<()>,
    ) -> Result<()> {
        let mut pending = match (&self.0, &old.0) {
            (None, None) => return Ok(()),
            (Some(a), Some(b)) => vec![(a, b)],
            _ => return Err(DocError::StalePatch),
        };
        while let Some((a, b)) = pending.pop() {
            if Arc::ptr_eq(a, b) {
                continue;
            }
            match (&**a, &**b) {
                (Node::Item(k, n), Node::Item(other, prior)) if k == other => {
                    if n.content_stamp != prior.content_stamp {
                        visit(*k, n.content_stamp)?
                    }
                }
                (Node::Fork(x), Node::Fork(y)) if x.len() == y.len() => {
                    for ((i, child), (j, prev)) in x.iter().zip(y) {
                        if i != j {
                            return Err(DocError::StalePatch);
                        }
                        if !Arc::ptr_eq(child, prev) {
                            pending.push((child, prev))
                        }
                    }
                }
                _ => return Err(DocError::StalePatch),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruning_shared_prefixes_restores_the_single_item_root() {
        let a = RichBlockId(NonZeroU64::MIN);
        let b = RichBlockId(NonZeroU64::new((1 << 63) | 1).unwrap());
        let mut map = PersistentMap::default();
        map.set(a, 1);
        map.set(b, 2);
        let prior = map.clone();
        map.set(a, 3);
        map.remove(b);
        assert!(matches!(map.0.as_deref(), Some(Node::Item(id, 3)) if *id == a));
        assert_eq!(prior.get(a), Some(&1));
        assert_eq!(prior.get(b), Some(&2));
        let empty = PersistentMap::default();
        assert_eq!(empty.changed_stamps(&empty, |_, _| unreachable!()), Ok(()));
    }
}
