//! (auditfix #506) The count of finished submissions only goes up: two threads that finish
//! submissions out of order (the line's runner and a settle) would otherwise put a smaller
//! number over a larger one, and objects parked for a submission already done would wait.

use std::sync::atomic::{AtomicU64, Ordering};

/// `finished` is at least `n`.
pub(crate) fn raise(finished: &AtomicU64, n: u64) {
    finished.fetch_max(n, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_finished_count_never_goes_back() {
        let finished = AtomicU64::new(0);
        raise(&finished, 10);
        raise(&finished, 7);
        assert_eq!(finished.load(Ordering::Acquire), 10);
        raise(&finished, 11);
        assert_eq!(finished.load(Ordering::Acquire), 11);
    }
}
