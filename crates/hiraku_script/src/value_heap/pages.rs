use std::{
    ops::{Index, IndexMut},
    sync::Arc,
};

const PAGE_LEN: usize = 256;

/// Internal arena lanes. Cloning an arena shares payload pages; only the lane
/// page touched by an allocation, release or mutation is copied.
#[derive(Clone, Debug)]
pub(super) struct Pages<T> {
    pages: Vec<Arc<Vec<T>>>,
    len: usize,
}
impl<T> Default for Pages<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}
impl<T: Clone> Pages<T> {
    pub(super) fn len(&self) -> usize {
        self.len
    }
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub(super) fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            return None;
        }
        self.pages.get(index / PAGE_LEN)?.get(index % PAGE_LEN)
    }
    pub(super) fn push(&mut self, value: T) {
        if self.len % PAGE_LEN == 0 {
            self.pages.push(Arc::new(Vec::with_capacity(PAGE_LEN)));
        }
        Arc::make_mut(self.pages.last_mut().expect("lane page")).push(value);
        self.len += 1;
    }
    pub(super) fn pop(&mut self) -> Option<T> {
        let value = Arc::make_mut(self.pages.last_mut()?).pop();
        self.len -= 1;
        if self.len % PAGE_LEN == 0 {
            self.pages.pop();
        }
        value
    }
}
impl<T: Clone> Index<usize> for Pages<T> {
    type Output = T;
    fn index(&self, index: usize) -> &T {
        self.get(index).expect("live arena index")
    }
}
impl<T: Clone> IndexMut<usize> for Pages<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        assert!(index < self.len);
        &mut Arc::make_mut(&mut self.pages[index / PAGE_LEN])[index % PAGE_LEN]
    }
}
