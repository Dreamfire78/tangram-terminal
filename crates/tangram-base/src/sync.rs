//! Small helpers around the standard synchronisation types.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Called by a background worker when it has something new (output, a finished job, a changed state), typically to
/// ask the UI for a repaint. Must be cheap and must not block.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Locks `m`, also after a thread panicked while holding it.
///
/// Use it where the data stays consistent at every point a holder can panic (holders replace whole values or the
/// state is only a cache): one panicking worker must not take down every other user of the mutex.
pub fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_works_after_a_holder_panicked() {
        let m = Arc::new(Mutex::new(1));
        let m2 = Arc::clone(&m);
        let r = std::thread::spawn(move || {
            let mut g = m2.lock().unwrap_or_else(PoisonError::into_inner);
            *g = 2;
            panic!("holder panics");
        })
        .join();
        assert!(r.is_err());
        assert!(m.is_poisoned());
        *lock(&m) += 1;
        assert_eq!(*lock(&m), 3);
    }

    #[test]
    fn lock_accepts_unsized_data() {
        let m: Box<Mutex<[u8]>> = Box::new(Mutex::new([1, 2, 3]));
        assert_eq!(lock(&m).len(), 3);
    }

    #[test]
    fn waker_is_called() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let w: Waker = Arc::new(move || {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let w2 = Arc::clone(&w);
        std::thread::spawn(move || w2()).join().ok();
        w();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}
