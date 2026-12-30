//! `sys.signals`: whether the program was asked to stop with SIGINT or SIGTERM. The native
//! runtime's port is in `os.c`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

static STOP: AtomicBool = AtomicBool::new(false);

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIG_DFL: usize = 0;

extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
}

extern "C" fn on_stop(signum: i32) {
    STOP.store(true, Ordering::SeqCst);
    // A second request of the same kind ends the program as usual.
    // SAFETY: `signal` may be called from a signal handler.
    unsafe { signal(signum, SIG_DFL) };
}

/// Catch the first SIGINT and SIGTERM from now on.
pub(crate) fn watch() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let handler = on_stop as extern "C" fn(i32) as usize;
        // SAFETY: the handler only stores to an atomic and calls `signal`.
        unsafe {
            signal(SIGINT, handler);
            signal(SIGTERM, handler);
        }
    });
}

pub(crate) fn requested() -> bool {
    STOP.load(Ordering::SeqCst)
}
