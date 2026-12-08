//! Lock acquisition that ignores poisoning.
//!
//! Every lock in this crate guards plain bytes, caches or counters that stay
//! consistent even when a thread panics while holding the lock. A poisoned
//! lock is therefore used as if it were not, so a panic on one thread (the
//! line counter, say) does not take every later read down with it.

use std::sync::{
    Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
};

/// Locks `m`, even if a panicking holder poisoned it.
#[inline]
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Read-locks `l`, even if a panicking writer poisoned it.
#[inline]
pub(crate) fn read<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(PoisonError::into_inner)
}

/// Write-locks `l`, even if a panicking writer poisoned it.
#[inline]
pub(crate) fn write<T>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(PoisonError::into_inner)
}
