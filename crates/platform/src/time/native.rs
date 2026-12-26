use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    sync::{OnceLock, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{Completer, Error, ErrorKind, Request, Result};

pub(super) fn monotonic() -> Duration {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed()
}

pub(super) fn unix_millis() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .map_err(|e| Error::new(ErrorKind::InvalidData, "time.unix_millis", e.to_string()))
}

struct Timer {
    at: Instant,
    done: Completer<()>,
}
impl PartialEq for Timer {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at
    }
}
impl Eq for Timer {}
impl PartialOrd for Timer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Timer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.at.cmp(&other.at)
    }
}

/// One thread serves every delay.
fn timer_thread() -> Result<&'static mpsc::Sender<Timer>> {
    static SENDER: OnceLock<std::io::Result<mpsc::Sender<Timer>>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Timer>();
        std::thread::Builder::new().name("efe-timer".into()).spawn(move || {
            let mut queue = BinaryHeap::<Reverse<Timer>>::new();
            loop {
                let now = Instant::now();
                while queue.peek().is_some_and(|t| t.0.at <= now) {
                    if let Some(Reverse(t)) = queue.pop() {
                        t.done.complete(Ok(()));
                    }
                }
                let next = match queue.peek() {
                    Some(t) => rx.recv_timeout(t.0.at.saturating_duration_since(now)),
                    None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                };
                match next {
                    Ok(t) => queue.push(Reverse(t)),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        })?;
        Ok(tx)
    });
    sender.as_ref().map_err(|e| Error::new(ErrorKind::Io, "time.delay", e.to_string()))
}

pub(super) fn delay(duration: Duration) -> Result<Request<()>> {
    let at = Instant::now().checked_add(duration).ok_or_else(|| Error::new(ErrorKind::TooLarge, "time.delay", "duration overflows"))?;
    let (done, request) = Request::pending();
    timer_thread()?.send(Timer { at, done }).map_err(|_| Error::new(ErrorKind::Disconnected, "time.delay", "timer thread stopped"))?;
    Ok(request)
}
