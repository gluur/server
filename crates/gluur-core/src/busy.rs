//! Knows for how long a driver has not answered, so that another thread can tell. A process that waits in a driver without end cannot say
//! so itself, and a signal does not end it either.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Milliseconds since `begin`, and 0 when no request runs.
static SINCE: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    static BEGIN: OnceLock<Instant> = OnceLock::new();
    BEGIN.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Does something in a driver. Only one thread may use this.
pub fn during<T>(work: impl FnOnce() -> T) -> T {
    SINCE.store(now(), Ordering::Relaxed);
    let result = work();
    SINCE.store(0, Ordering::Relaxed);
    result
}

/// Whether something in a driver takes longer than this.
pub fn longer_than(limit: Duration) -> bool {
    match SINCE.load(Ordering::Relaxed) {
        0 => false,
        since => u128::from(now().saturating_sub(since)) > limit.as_millis(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_request_that_takes_long_counts() {
        let limit = Duration::from_millis(20);
        assert!(!longer_than(limit));
        during(|| {
            assert!(!longer_than(Duration::from_secs(9)));
            std::thread::sleep(3 * limit);
            assert!(longer_than(limit));
        });
        assert!(!longer_than(limit));
    }
}
