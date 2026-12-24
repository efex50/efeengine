use super::*;
use std::time::{Duration, Instant};

fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

fn live(pool: &Pool) -> usize {
    let mut workers = lock_nb(&pool.workers);
    workers.prune();
    workers.len()
}

#[test]
fn grow_then_shrink() {
    let pool = Pool::new(2, None).unwrap();
    assert_eq!((pool.size(), live(&pool)), (2, 2));
    pool.resize(5).unwrap();
    pool.resize(5).unwrap();
    assert_eq!((pool.size(), live(&pool)), (5, 5));
    pool.resize(0).unwrap();
    assert_eq!(pool.size(), 1);
    assert!(wait_until(|| live(&pool) == 1));
    let (job, handle) = JobHandle::wrap(|| 9);
    pool.execute(job);
    assert_eq!(handle.join(), 9);
}

#[test]
fn dedicated_workers_stop_with_their_handle() {
    let pool = Pool::new(1, None).unwrap();
    let mut handles: Vec<_> = (0..4).map(|_| pool.dedicated().unwrap()).collect();
    assert_eq!(live(&pool), 5);
    let keep = handles.pop().unwrap();
    drop(handles);
    assert!(wait_until(|| live(&pool) == 2));
    assert_eq!(keep.spawn(|| 7).join(), 7);
    // Dropping the pool stops it even though its handle is alive.
    drop(pool);
    assert!(keep.spawn(|| 1).recv_timeout(Duration::from_secs(5)).is_err());
}

#[test]
fn jobs_complete_across_resizes() {
    let pool = Pool::new(2, None).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for size in [2, 6, 1, 3] {
        pool.resize(size).unwrap();
        for _ in 0..50 {
            let count = count.clone();
            let (job, handle) = JobHandle::wrap(move || {
                std::thread::sleep(Duration::from_millis(1));
                count.fetch_add(1, Ordering::SeqCst);
            });
            pool.execute(job);
            handles.push(handle);
        }
    }
    handles.into_iter().for_each(JobHandle::join);
    assert_eq!(count.load(Ordering::SeqCst), 200);
    assert_eq!(pool.size(), 3);
    assert!(wait_until(|| live(&pool) == 3));
}

// The only test of the global pool, so its size is not changed under it.
#[test]
fn global_pool() {
    resize_pool(3).unwrap();
    assert_eq!(pool_size(), 3);
    assert_eq!(spawn(|| 1 + 1).unwrap().wait().unwrap(), 2);
    assert_eq!(pool_size(), 3);
    init_pool(2, None).unwrap();
    assert_eq!(pool_size(), 2);
    let failed = spawn(|| -> u8 { panic!("job") }).unwrap().wait();
    assert_eq!(failed.unwrap_err().kind, ErrorKind::Disconnected);
    // The worker survived the panic.
    let both = [spawn(|| 1).unwrap(), spawn(|| 2).unwrap()];
    assert_eq!(both.map(|r| r.wait().unwrap()), [1, 2]);
    assert_eq!(spawn_job(|| 5).unwrap().join(), 5);
    assert_eq!(dedicated_worker().unwrap().spawn(|| 6).join(), 6);
}
