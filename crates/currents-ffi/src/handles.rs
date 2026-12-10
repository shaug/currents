//! Handles the C caller holds in place of Rust pointers. Every table issues
//! its handles from one process-wide counter that starts at 1, so no handle
//! is ever issued twice.
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

/// The next handle any table issues.
static NEXT: Mutex<u64> = Mutex::new(1);

/// Issues the next handle, or `None` once the counter has issued every
/// handle it can.
fn issue() -> Option<u64> {
    let mut next = NEXT.lock().unwrap_or_else(PoisonError::into_inner);
    let handle = *next;
    *next = handle.checked_add(1)?;
    Some(handle)
}

/// The entries one kind of handle names, under one lock.
pub(crate) struct Handles<T>(Mutex<BTreeMap<u64, T>>);
impl<T> Handles<T> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    /// Stores `entry` under a new handle. Once the counter has issued every
    /// handle it can, keeps nothing and gives `entry` back.
    pub(crate) fn insert(&self, entry: T) -> Result<u64, T> {
        let Some(handle) = issue() else {
            return Err(entry);
        };
        self.entries().insert(handle, entry);
        Ok(handle)
    }

    /// Removes and returns the entry `handle` names, if it names one.
    pub(crate) fn remove(&self, handle: u64) -> Option<T> {
        self.entries().remove(&handle)
    }

    /// No code panics while it holds the lock, so a poisoned lock still
    /// guards a whole map.
    fn entries(&self) -> MutexGuard<'_, BTreeMap<u64, T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
