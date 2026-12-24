//! The job pool. One shared channel feeds N resizable workers; dedicated workers have their own.
//!
//! The global pool is used through [`init_pool`], [`spawn`], [`execute`] and [`dedicated_worker`];
//! [`Pool`] itself is public for owners of a private pool.
//! `resize` and `dedicated` belong to the main thread in the browser.

// Without threads no worker ever runs a job loop.
#![cfg_attr(all(target_family = "wasm", not(target_feature = "atomics")), allow(dead_code))]

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

#[cfg(not(target_family = "wasm"))]
use super::native::Workers;
#[cfg(target_family = "wasm")]
use super::web::Workers;
use crate::{Error, ErrorKind, Request, Result, sync::lock_nb};

/// Workers of a pool nobody sized.
pub const DEFAULT_POOL_SIZE: usize = 2;

/// How many workers to spawn on `cores` cores, leaving room for the main, render and audio threads.
pub fn worker_count(cores: usize) -> usize {
    let reserve = match cores {
        0..=3 => 1,
        4..=5 => 2,
        6..=9 => 3,
        _ => 4,
    };
    cores.saturating_sub(reserve).max(1)
}

pub(super) enum Job {
    Run(Box<dyn FnOnce() + Send + 'static>),
    Stop,
}

/// Counts "please exit" requests for the resizable workers.
///
/// Shrinking adds N to the counter and queues N `Stop` jobs. A worker that pops one exits only if it
/// can take a request off the counter; otherwise the `Stop` is stale (a later grow cancelled it).
#[derive(Default)]
pub(super) struct KillGate(AtomicUsize);

impl KillGate {
    fn request(&self, n: usize) {
        self.0.fetch_add(n, Ordering::SeqCst);
    }
    /// Cancels up to `n` pending requests, returns how many were cancelled.
    fn cancel(&self, n: usize) -> usize {
        let mut cur = self.0.load(Ordering::SeqCst);
        loop {
            let take = cur.min(n);
            if take == 0 {
                return 0;
            }
            match self.0.compare_exchange_weak(cur, cur - take, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return take,
                Err(actual) => cur = actual,
            }
        }
    }
}

/// Everything a worker thread owns.
pub(super) struct WorkerContext {
    jobs: flume::Receiver<Job>,
    /// `None` for dedicated workers: any `Stop` ends them.
    kills: Option<Arc<KillGate>>,
    /// Set right before the worker leaves its loop.
    pub(super) done: Arc<AtomicBool>,
}

impl WorkerContext {
    pub(super) fn run(self) {
        let WorkerContext { jobs, kills, done } = self;
        while let Ok(job) = jobs.recv() {
            match job {
                // A panicking job must not take the worker (and the pool size) with it.
                Job::Run(f) => drop(catch_unwind(AssertUnwindSafe(f))),
                Job::Stop => {
                    if kills.as_ref().is_none_or(|k| k.cancel(1) == 1) {
                        break;
                    }
                }
            }
        }
        drop((jobs, kills));
        done.store(true, Ordering::SeqCst);
    }
}

/// The result of a job, received over a channel. [`spawn`] returns a [`Request`] instead.
pub struct JobHandle<T> {
    rx: oneshot::Receiver<T>,
}

impl<T: Send + 'static> JobHandle<T> {
    fn wrap(f: impl FnOnce() -> T + Send + 'static) -> (Box<dyn FnOnce() + Send>, Self) {
        let (tx, rx) = oneshot::channel::<T>();
        let job = move || drop(tx.send(f()));
        (Box::new(job), Self { rx })
    }

    /// Blocks until the job finishes. Panics if it panicked. Native only.
    #[cfg(not(target_family = "wasm"))]
    pub fn join(self) -> T {
        self.rx.recv().expect("the job panicked or was discarded")
    }
    #[cfg(not(target_family = "wasm"))]
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> std::result::Result<T, oneshot::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
    pub fn is_finished(&self) -> bool {
        self.rx.has_message()
    }
    pub fn try_recv(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }
}

/// A worker that runs only the jobs given to it. Dropping the handle stops it after those.
pub struct WorkerHandle {
    jobs: flume::Sender<Job>,
}

impl WorkerHandle {
    pub fn spawn<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> JobHandle<T> {
        let (job, handle) = JobHandle::wrap(f);
        // If the worker is gone the job is dropped and the handle never finishes.
        let _ = self.jobs.send(Job::Run(job));
        handle
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        let _ = self.jobs.send(Job::Stop);
    }
}

pub struct Pool {
    sender: flume::Sender<Job>,
    receiver: flume::Receiver<Job>,
    /// Target number of resizable workers.
    target: AtomicUsize,
    kills: Arc<KillGate>,
    /// Sender of each dedicated worker, so that `Drop` can stop it while its handle lives.
    dedicated: Mutex<Vec<(flume::Sender<Job>, Arc<AtomicBool>)>>,
    /// Also serializes resizes.
    workers: Mutex<Workers>,
}

impl Pool {
    /// A pool of `size` (at least 1) workers. `wasm_js` is the path of the wasm-bindgen JS module,
    /// required in the browser and ignored natively.
    pub fn new(size: usize, wasm_js: Option<&str>) -> Result<Self> {
        let (sender, receiver) = flume::unbounded();
        let pool = Self {
            sender,
            receiver,
            target: AtomicUsize::new(0),
            kills: Arc::default(),
            dedicated: Mutex::default(),
            workers: Mutex::new(Workers::new(wasm_js)?),
        };
        pool.resize(size)?;
        Ok(pool)
    }

    pub fn execute(&self, f: impl FnOnce() + Send + 'static) {
        // The pool owns a receiver, so the channel is never disconnected.
        let _ = self.sender.send(Job::Run(Box::new(f)));
    }

    pub fn size(&self) -> usize {
        self.target.load(Ordering::SeqCst)
    }

    /// Grows or shrinks (at least 1). Never waits for running jobs: a busy worker finishes its job,
    /// and those queued before the request, then exits. On error the size is what could be reached.
    pub fn resize(&self, size: usize) -> Result<()> {
        let size = size.max(1);
        let mut workers = lock_nb(&self.workers);
        workers.prune();
        let current = self.target.load(Ordering::SeqCst);
        if size > current {
            let mut reached = current + self.kills.cancel(size - current);
            let mut result = Ok(());
            while reached < size && result.is_ok() {
                result = workers.spawn(self.context(self.receiver.clone(), Some(self.kills.clone())));
                reached += usize::from(result.is_ok());
            }
            self.target.store(reached, Ordering::SeqCst);
            return result;
        }
        self.kills.request(current - size);
        for _ in size..current {
            let _ = self.sender.send(Job::Stop);
        }
        self.target.store(size, Ordering::SeqCst);
        Ok(())
    }

    pub fn dedicated(&self) -> Result<WorkerHandle> {
        let (jobs, receiver) = flume::unbounded();
        let context = self.context(receiver, None);
        let done = context.done.clone();
        {
            let mut workers = lock_nb(&self.workers);
            workers.prune();
            workers.spawn(context)?;
        }
        let mut dedicated = lock_nb(&self.dedicated);
        dedicated.retain(|(_, done)| !done.load(Ordering::SeqCst));
        dedicated.push((jobs.clone(), done));
        Ok(WorkerHandle { jobs })
    }

    fn context(&self, jobs: flume::Receiver<Job>, kills: Option<Arc<KillGate>>) -> WorkerContext {
        WorkerContext { jobs, kills, done: Arc::default() }
    }
}

impl Drop for Pool {
    /// Stops every worker after the jobs already queued. Native waits for them; the browser cannot.
    fn drop(&mut self) {
        let size = self.size();
        self.kills.request(size);
        for _ in 0..size {
            let _ = self.sender.send(Job::Stop);
        }
        for (jobs, _) in lock_nb(&self.dedicated).iter() {
            let _ = jobs.send(Job::Stop);
        }
        lock_nb(&self.workers).join();
    }
}

static GLOBAL: OnceLock<Pool> = OnceLock::new();
/// Size asked for before the pool existed (0: none).
static WANTED: AtomicUsize = AtomicUsize::new(0);

/// The global pool, if it was initialized or used.
pub fn global() -> Option<&'static Pool> {
    GLOBAL.get()
}

fn wanted() -> usize {
    match WANTED.load(Ordering::SeqCst) {
        0 => DEFAULT_POOL_SIZE,
        n => n,
    }
}

/// Creates the global pool with `workers` workers, or resizes it. In the browser call it on the
/// main thread with the wasm-bindgen JS path; it fails (and leaves no pool) if workers cannot start,
/// e.g. on a page that is not cross-origin isolated.
pub fn init_pool(workers: usize, wasm_js: Option<&str>) -> Result<()> {
    WANTED.store(workers.max(1), Ordering::SeqCst);
    #[cfg(target_family = "wasm")]
    if let Some(path) = wasm_js {
        super::web::set_wasm_js(path);
    }
    if let Some(pool) = GLOBAL.get() {
        return pool.resize(workers);
    }
    let pool = Pool::new(workers, wasm_js)?;
    // Lost race: the other pool is resized and this one stops.
    if let Err(extra) = GLOBAL.set(pool) {
        drop(extra);
        return resize_pool(workers);
    }
    Ok(())
}

/// Changes the number of workers (at least 1). Before the pool exists this records the size.
/// `Unsupported` in a build without threads.
pub fn resize_pool(workers: usize) -> Result<()> {
    if !super::BUILT_WITH_THREADS {
        return Err(Error::new(ErrorKind::Unsupported, "thread.pool", "this wasm build has no threads"));
    }
    WANTED.store(workers.max(1), Ordering::SeqCst);
    match GLOBAL.get() {
        Some(pool) => pool.resize(workers),
        None => Ok(()),
    }
}

/// The number of workers the global pool has, or will have when created. 0 in a build without
/// threads.
pub fn pool_size() -> usize {
    if !super::BUILT_WITH_THREADS {
        return 0;
    }
    GLOBAL.get().map_or_else(wanted, Pool::size)
}

fn require() -> Result<&'static Pool> {
    if let Some(pool) = GLOBAL.get() {
        return Ok(pool);
    }
    // A native pool can be created from anywhere; a browser one needs `init_pool`.
    #[cfg(not(target_family = "wasm"))]
    {
        init_pool(wanted(), None)?;
        GLOBAL.get().ok_or_else(|| Error::new(ErrorKind::NotReady, "thread.pool", "the pool is not initialized"))
    }
    #[cfg(target_family = "wasm")]
    Err(Error::new(ErrorKind::NotReady, "thread.pool", "no workers: call thread::init_pool first"))
}

/// Runs `job` on the pool. A job that panics fails the request with `Disconnected`.
pub fn spawn<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Result<Request<T>> {
    let (done, request) = Request::pending();
    require()?.execute(move || done.complete(Ok(job())));
    Ok(request)
}

/// Runs `job` on the pool without a result.
pub fn execute(job: impl FnOnce() + Send + 'static) -> Result<()> {
    require()?.execute(job);
    Ok(())
}

/// Like [`spawn`], returning a channel handle.
pub fn spawn_job<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Result<JobHandle<T>> {
    let pool = require()?;
    let (job, handle) = JobHandle::wrap(job);
    pool.execute(job);
    Ok(handle)
}

/// A new dedicated worker.
pub fn dedicated_worker() -> Result<WorkerHandle> {
    require()?.dedicated()
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;
