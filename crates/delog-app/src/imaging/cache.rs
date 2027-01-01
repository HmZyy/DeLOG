use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use delog_core::identity::SourceId;

use super::decode::Picture;
use super::loader::{FrameKey, FrameResult};

const ENTRY_OVERHEAD: usize = 256;

pub(super) struct FrameCache {
    budget: usize,
    bytes: usize,
    tick: u64,
    entries: HashMap<FrameKey, (FrameResult, u64)>,
    order: BTreeMap<u64, FrameKey>,
}

impl FrameCache {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            bytes: 0,
            tick: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    pub fn contains(&self, key: &FrameKey) -> bool {
        self.entries.contains_key(key)
    }

    pub fn newest_between(&self, before: &FrameKey, after: usize) -> Option<(usize, Arc<Picture>)> {
        self.entries
            .iter()
            .filter(|(key, _)| (key.source, key.topic) == (before.source, before.topic))
            .filter(|(key, _)| after < key.index && key.index < before.index)
            .filter_map(|(key, (result, _))| Some((key.index, result.as_ref().ok()?)))
            .max_by_key(|(index, _)| *index)
            .map(|(index, picture)| (index, Arc::clone(picture)))
    }

    pub fn get(&mut self, key: &FrameKey) -> Option<FrameResult> {
        let (result, tick) = self.entries.get_mut(key)?;
        self.order.remove(tick);
        self.tick += 1;
        *tick = self.tick;
        self.order.insert(self.tick, *key);
        Some(result.clone())
    }

    pub fn insert(&mut self, key: FrameKey, result: FrameResult) {
        self.remove(&key);
        self.bytes += size(&result);
        self.tick += 1;
        self.order.insert(self.tick, key);
        self.entries.insert(key, (result, self.tick));
        while self.bytes > self.budget {
            let Some((_, oldest)) = self.order.first_key_value() else {
                break;
            };
            let oldest = *oldest;
            self.remove(&oldest);
        }
    }

    pub fn remove(&mut self, key: &FrameKey) {
        if let Some((result, tick)) = self.entries.remove(key) {
            self.bytes -= size(&result);
            self.order.remove(&tick);
        }
    }

    pub fn forget(&mut self, source: SourceId) {
        let keys: Vec<FrameKey> = self
            .entries
            .keys()
            .filter(|key| key.source == source)
            .copied()
            .collect();
        for key in keys {
            self.remove(&key);
        }
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

fn size(result: &FrameResult) -> usize {
    ENTRY_OVERHEAD + result.as_ref().map_or(0, |picture| picture.rgba.capacity())
}
