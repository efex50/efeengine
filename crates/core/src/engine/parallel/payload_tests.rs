use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};

use super::Executor;

/// A panic payload that panics again when it is thrown away.
struct Bomb;

impl Drop for Bomb {
    fn drop(&mut self) {
        panic!("payload drop");
    }
}

// Only the first payload is re-raised; the others are dropped inside `run`, and that must not
// unwind past tasks that are still running.
#[test]
fn a_discarded_payload_that_panics_on_drop_stays_inside_run() {
    for threads in [1, 4] {
        let exec = Executor::new(threads);
        let mut first = || panic!("first");
        let mut second = || panic_any(Bomb);
        let mut ran = false;
        let mut third = || ran = true;
        let payload = catch_unwind(AssertUnwindSafe(|| exec.run(&mut [&mut first, &mut second, &mut third]))).unwrap_err();
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"first"), "{threads} threads");
        assert!(ran, "{threads} threads");
    }
}
