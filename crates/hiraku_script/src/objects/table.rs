use super::ObjectId;
use crate::nanbox::Slot;
use std::{collections::BTreeMap, sync::Arc};

const PAGE_IDS: u32 = 256;

/// Sparse pages keep hostile, widely separated IDs cheap. Checkpoints share
/// both the directory and pages; a write copies only one page of scalar slots.
#[derive(Clone, Debug, Default)]
pub(super) struct ObjectTable {
    pages: Arc<BTreeMap<u32, Arc<BTreeMap<ObjectId, Slot>>>>,
    len: usize,
}

impl ObjectTable {
    pub(super) fn len(&self) -> usize {
        self.len
    }
    pub(super) fn shares_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pages, &other.pages)
    }
    pub(super) fn get(&self, id: &ObjectId) -> Option<&Slot> {
        self.pages.get(&(id.0 / PAGE_IDS))?.get(id)
    }
    pub(super) fn get_mut(&mut self, id: &ObjectId) -> Option<&mut Slot> {
        if self.get(id).is_none() {
            return None;
        }
        Arc::make_mut(Arc::make_mut(&mut self.pages).get_mut(&(id.0 / PAGE_IDS))?).get_mut(id)
    }
    pub(super) fn insert(&mut self, id: ObjectId, slot: Slot) {
        let page = Arc::make_mut(&mut self.pages)
            .entry(id.0 / PAGE_IDS)
            .or_default();
        if Arc::make_mut(page).insert(id, slot).is_none() {
            self.len += 1;
        }
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = (&ObjectId, &Slot)> {
        self.pages.values().flat_map(|page| page.iter())
    }
    pub(super) fn keys(&self) -> impl Iterator<Item = &ObjectId> {
        self.iter().map(|(id, _)| id)
    }
    pub(super) fn values(&self) -> impl Iterator<Item = &Slot> {
        self.iter().map(|(_, slot)| slot)
    }
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&ObjectId, &Slot) -> bool) {
        let removed: Vec<_> = self
            .iter()
            .filter_map(|(id, slot)| (!keep(id, slot)).then_some(*id))
            .collect();
        if removed.is_empty() {
            return;
        }
        let pages = Arc::make_mut(&mut self.pages);
        for id in removed {
            let key = id.0 / PAGE_IDS;
            let page = pages.get_mut(&key).expect("existing object page");
            Arc::make_mut(page).remove(&id);
            self.len -= 1;
            if page.is_empty() {
                pages.remove(&key);
            }
        }
    }
}
