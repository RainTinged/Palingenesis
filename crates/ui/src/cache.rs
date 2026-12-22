//! 有界 FIFO 缓存：字体/图标缓存不能随输入无限增长，命中路径仍保持 O(1)。

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// 插入到达 `limit` 后淘汰最早插入且仍存活的键。
/// 覆盖已有键只更新值，不改变它在队列中的位置，也不会误淘汰别的条目。
pub(crate) struct BoundedCache<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
    limit: usize,
}

impl<K: Eq + Hash + Clone, V> BoundedCache<K, V> {
    pub(crate) fn new(limit: usize) -> Self {
        assert!(limit > 0, "bounded cache limit must be positive");
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            limit,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    /// 成功插入返回 `None`；覆盖已有键返回旧值。
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        if let Some(slot) = self.map.get_mut(&key) {
            return Some(std::mem::replace(slot, value));
        }
        while self.map.len() >= self.limit {
            if self.pop_oldest().is_none() {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
        None
    }

    pub(crate) fn pop_oldest(&mut self) -> Option<(K, V)> {
        while let Some(key) = self.order.pop_front() {
            if let Some(value) = self.map.remove(&key) {
                return Some((key, value));
            }
        }
        None
    }

    /// 清空并取出全部元素（GDI HFONT 在 Drop 时要逐个 DeleteObject）。
    pub(crate) fn drain(&mut self) -> impl Iterator<Item = (K, V)> + '_ {
        self.order.clear();
        self.map.drain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_insertion_when_full() {
        let mut cache = BoundedCache::new(3);
        assert_eq!(cache.insert("a", 1), None);
        assert_eq!(cache.insert("b", 2), None);
        assert_eq!(cache.insert("c", 3), None);
        assert_eq!(cache.len(), 3);

        assert_eq!(cache.insert("d", 4), None);
        assert_eq!(cache.len(), 3);
        assert!(cache.get(&"a").is_none());
        assert_eq!(cache.get(&"b"), Some(&2));
        assert_eq!(cache.get(&"c"), Some(&3));
        assert_eq!(cache.get(&"d"), Some(&4));
    }

    #[test]
    fn overwrite_does_not_evict_or_duplicate_queue_entry() {
        let mut cache = BoundedCache::new(2);
        cache.insert("a", 1);
        cache.insert("b", 2);
        assert_eq!(cache.insert("a", 10), Some(1));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&"a"), Some(&10));
        assert_eq!(cache.get(&"b"), Some(&2));

        // 覆盖不会刷新 FIFO 年龄：下一次新键仍淘汰最早的 a。
        cache.insert("c", 3);
        assert!(cache.get(&"a").is_none());
        assert_eq!(cache.get(&"b"), Some(&2));
        assert_eq!(cache.get(&"c"), Some(&3));
    }

    #[test]
    fn pop_oldest_returns_live_entries_in_insertion_order() {
        let mut cache = BoundedCache::new(4);
        cache.insert(1, "one");
        cache.insert(2, "two");
        cache.insert(1, "ONE");
        assert_eq!(cache.pop_oldest(), Some((1, "ONE")));
        assert_eq!(cache.pop_oldest(), Some((2, "two")));
        assert_eq!(cache.pop_oldest(), None);
        assert_eq!(cache.len(), 0);
        cache.insert(3, "three");
        assert_eq!(cache.get(&3), Some(&"three"));
    }
}
