use std::sync::{Mutex, MutexGuard, TryLockError};

/// Lock a std `Mutex` without ever waiting in the OS: spin on `try_lock`. A contended std `Mutex`
/// waits with `Atomics.wait` on wasm, which throws on the browser main thread. Only for locks held
/// for very short sections. A poisoned lock is recovered.
pub(crate) fn lock_nb<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    loop {
        match m.try_lock() {
            Ok(g) => return g,
            Err(TryLockError::Poisoned(e)) => return e.into_inner(),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}
