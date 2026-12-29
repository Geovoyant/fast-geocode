use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Mutex, MutexGuard, PoisonError},
};

use crate::error::Result;

pub(crate) struct Memo<K, V, const ENTRIES: usize = { 1 << 16 }>(Mutex<HashMap<K, V>>);

impl<K, V, const ENTRIES: usize> Default for Memo<K, V, ENTRIES> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: Eq + Hash, V: Clone, const ENTRIES: usize> Memo<K, V, ENTRIES> {
    pub(crate) fn get_or(&self, key: K, make: impl FnOnce() -> Result<V>) -> Result<V> {
        if let Some(held) = self.held().get(&key) {
            return Ok(held.clone());
        }
        let made = make()?;
        let mut held = self.held();
        if held.len() >= ENTRIES {
            held.clear();
        }
        held.insert(key, made.clone());
        Ok(made)
    }

    fn held(&self) -> MutexGuard<'_, HashMap<K, V>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
