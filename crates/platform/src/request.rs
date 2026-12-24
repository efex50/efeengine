//! [`Request`]: a single-consumer completion handle that never blocks the thread polling it.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use crate::{Error, ErrorKind, Result, sync::lock_nb};

struct State<T> {
    result: Option<Result<T>>,
    /// A result (or a cancellation) has been stored; it may already have been taken.
    done: bool,
    cancelled: bool,
    waker: Option<Waker>,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    #[cfg(not(target_family = "wasm"))]
    ready: std::sync::Condvar,
}

impl<T> Shared<T> {
    fn finish(&self, result: Result<T>, cancelled: bool) {
        let waker = {
            let mut s = lock_nb(&self.state);
            if s.done {
                return;
            }
            s.done = true;
            s.cancelled = cancelled;
            s.result = Some(result);
            s.waker.take()
        };
        #[cfg(not(target_family = "wasm"))]
        self.ready.notify_all();
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// The result of an operation that completes later. Poll it with [`Request::try_take`] (once per
/// frame, for example) or `.await` it. Dropping it abandons the result.
#[must_use = "dropping a Request discards its result and its error"]
pub struct Request<T> {
    shared: Arc<Shared<T>>,
}

/// The producing side of a [`Request`]. Dropping it without completing makes the request fail
/// with [`ErrorKind::Disconnected`].
pub struct Completer<T> {
    shared: Arc<Shared<T>>,
}

impl<T> Request<T> {
    /// A request that is completed by the returned [`Completer`].
    pub fn pending() -> (Completer<T>, Request<T>) {
        let shared = Arc::new(Shared {
            state: Mutex::new(State { result: None, done: false, cancelled: false, waker: None }),
            #[cfg(not(target_family = "wasm"))]
            ready: std::sync::Condvar::new(),
        });
        (Completer { shared: shared.clone() }, Request { shared })
    }

    /// An already completed request.
    pub fn ready(result: Result<T>) -> Self {
        let (completer, request) = Self::pending();
        completer.complete(result);
        request
    }

    /// The result, once. `None` while pending and after the result was taken. Never blocks.
    pub fn try_take(&mut self) -> Option<Result<T>> {
        lock_nb(&self.shared.state).result.take()
    }

    /// Best effort: a pending request fails with [`ErrorKind::Cancelled`] and the producer may stop
    /// early. A completed one is unchanged, and a write already under way may still be committed.
    pub fn cancel(&mut self) {
        self.shared.finish(Err(Error::new(ErrorKind::Cancelled, "request", "cancelled")), true);
    }

    /// Blocks until completion. Native only: the browser main thread must not wait.
    #[cfg(not(target_family = "wasm"))]
    pub fn wait(self) -> Result<T> {
        let mut s = lock_nb(&self.shared.state);
        loop {
            if let Some(r) = s.result.take() {
                return r;
            }
            if s.done {
                return Err(Error::new(ErrorKind::Cancelled, "request", "the result was already taken"));
            }
            s = self.shared.ready.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl<T> Future for Request<T> {
    type Output = Result<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<T>> {
        let mut s = lock_nb(&self.shared.state);
        if let Some(r) = s.result.take() {
            Poll::Ready(r)
        } else if s.done {
            Poll::Ready(Err(Error::new(ErrorKind::Cancelled, "request", "the result was already taken")))
        } else {
            s.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

impl<T> Completer<T> {
    /// Stores the result. Ignored if the request was cancelled.
    pub fn complete(self, result: Result<T>) {
        self.shared.finish(result, false);
    }

    /// True once nobody can receive the result any more (cancelled or dropped).
    pub fn is_abandoned(&self) -> bool {
        Arc::strong_count(&self.shared) == 1 || lock_nb(&self.shared.state).cancelled
    }
}

impl<T> Drop for Completer<T> {
    fn drop(&mut self) {
        // No-op after `complete` or `cancel`.
        self.shared.finish(Err(Error::new(ErrorKind::Disconnected, "request", "the operation was dropped before completing")), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_then_taken_once() {
        let (c, mut r) = Request::<u32>::pending();
        assert!(r.try_take().is_none());
        c.complete(Ok(7));
        assert_eq!(r.try_take().unwrap().unwrap(), 7);
        assert!(r.try_take().is_none());
    }

    #[test]
    fn dropped_completer_disconnects() {
        let (c, mut r) = Request::<()>::pending();
        drop(c);
        assert_eq!(r.try_take().unwrap().unwrap_err().kind, ErrorKind::Disconnected);
    }

    #[test]
    fn cancel_wins_over_later_completion() {
        let (c, mut r) = Request::<u32>::pending();
        r.cancel();
        assert!(c.is_abandoned());
        c.complete(Ok(1));
        assert_eq!(r.try_take().unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    }

    #[test]
    fn cancel_cannot_undo_a_result() {
        let (c, mut r) = Request::<u32>::pending();
        c.complete(Ok(1));
        r.cancel();
        assert_eq!(r.try_take().unwrap().unwrap(), 1);
    }

    #[test]
    fn dropped_request_abandons() {
        let (c, r) = Request::<u32>::pending();
        assert!(!c.is_abandoned());
        drop(r);
        assert!(c.is_abandoned());
    }

    #[test]
    fn wait_across_threads() {
        let (c, r) = Request::<u32>::pending();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            c.complete(Ok(3));
        });
        assert_eq!(r.wait().unwrap(), 3);
        t.join().unwrap();
    }
}
