//! Where browser handles live. JS objects cannot move between threads, so other threads send jobs:
//! to the main thread's queue, or to a dedicated I/O worker once the boot started one. Nothing waits.

use std::{sync::OnceLock, time::Duration};

use crate::{Error, ErrorKind, Request, Result, thread};

type Job = Box<dyn FnOnce() + Send>;

static MAIN: OnceLock<flume::Sender<Job>> = OnceLock::new();
static IO: OnceLock<flume::Sender<Job>> = OnceLock::new();

async fn serve(jobs: flume::Receiver<Job>) {
    while let Ok(job) = jobs.recv_async().await {
        job();
    }
}

fn send(queue: &flume::Sender<Job>, operation: &'static str, job: Job) -> Result<()> {
    queue.send(job).map_err(|_| Error::new(ErrorKind::Disconnected, operation, "the I/O thread stopped"))
}

/// Runs `job` on the main thread's event loop.
pub(crate) fn run_main(operation: &'static str, job: impl FnOnce() + Send + 'static) -> Result<()> {
    if MAIN.get().is_none() {
        if !thread::is_main_thread() {
            return Err(Error::new(ErrorKind::NotReady, operation, "the platform was not booted on the main thread"));
        }
        let (tx, rx) = flume::unbounded();
        if MAIN.set(tx).is_ok() {
            wasm_bindgen_futures::spawn_local(serve(rx));
        }
    }
    match MAIN.get() {
        Some(queue) => send(queue, operation, Box::new(job)),
        None => Err(Error::new(ErrorKind::NotReady, operation, "no main queue")),
    }
}

/// Runs `job` on the I/O thread: the dedicated worker if there is one, else the main thread.
pub(crate) fn run(operation: &'static str, job: impl FnOnce() + Send + 'static) -> Result<()> {
    match IO.get() {
        Some(queue) => send(queue, operation, Box::new(job)),
        None => run_main(operation, job),
    }
}

/// Starts the dedicated I/O worker from the main thread. On failure (no shared memory, CSP, no
/// module workers) jobs keep running on the main thread.
pub(crate) async fn start_io_worker(timeout: Duration) -> Result<()> {
    if IO.get().is_some() {
        return Ok(());
    }
    let (tx, rx) = flume::unbounded::<Job>();
    let (started, mut ready) = Request::<()>::pending();
    thread::spawn_event_worker(Box::new(move || {
        started.complete(Ok(()));
        wasm_bindgen_futures::spawn_local(async move {
            serve(rx).await;
            thread::close_current_worker();
        });
    }))?;
    let mut expired = crate::time::delay(timeout)?;
    std::future::poll_fn(|cx| {
        use std::{future::Future, pin::Pin, task::Poll};
        if let Poll::Ready(result) = Pin::new(&mut ready).poll(cx) {
            return Poll::Ready(result);
        }
        Pin::new(&mut expired).poll(cx).map(|_| Err(Error::new(ErrorKind::TimedOut, "platform.io_worker", "the worker did not start")))
    })
    .await?;
    let _ = IO.set(tx);
    Ok(())
}
