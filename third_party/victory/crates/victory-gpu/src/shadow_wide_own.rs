//! (hitchfree, speed audit round 5 #24) `VICTORY_WIDE_OWN_JOBS=1`, Live, off unless set: a
//! [`super::wide`] caller that helps while it waits runs only its own call's jobs. Every caller
//! shares the pool's one FIFO, and a joiner took whatever was at its front: the submitting
//! thread, joining a small batch of its own, could run `buffer_ahead`'s CreateCommittedResource
//! jobs another caller queued (2.6-3.8 s at world entry). With the switch a call's jobs sit in a
//! queue of their own; the pool gets one stand-in per job that runs the next of them, if the
//! caller has not run it already.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::Job;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_WIDE_OWN_JOBS");

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// One call's jobs.
#[derive(Default)]
pub(super) struct Own(Arc<Mutex<VecDeque<Job>>>);

impl Own {
    /// Keeps `job`; returns the stand-in for the pool's queue.
    pub(super) fn add(&self, job: Job) -> Job {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push_back(job);
        let own = self.0.clone();
        Box::new(move || {
            let next = own.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            if let Some(job) = next {
                job();
            }
        })
    }

    /// The next of this call's jobs no one has run yet.
    pub(super) fn take(&self) -> Option<Job> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_WIDE_OWN_JOBS", "1", on, false, true);
    }

    /// Each job runs once, whether the caller or a stand-in takes it, and the caller never
    /// takes another call's job.
    #[test]
    fn each_job_runs_once_and_the_caller_takes_only_its_own() {
        let ran = Arc::new(AtomicUsize::new(0));
        let mine = Own::default();
        let other = Own::default();
        let mut pool: VecDeque<Job> = VecDeque::new();
        let count = |n: usize| -> Job {
            let ran = ran.clone();
            Box::new(move || {
                ran.fetch_add(n, Ordering::SeqCst);
            })
        };
        pool.push_back(other.add(count(100)));
        for _ in 0..3 {
            pool.push_back(mine.add(count(1)));
        }
        // A worker runs the pool's front: the other call's job.
        pool.pop_front().unwrap()();
        assert_eq!(ran.load(Ordering::SeqCst), 100);
        // The caller runs two of its own, a worker one stand-in.
        mine.take().unwrap()();
        pool.pop_front().unwrap()();
        mine.take().unwrap()();
        assert!(mine.take().is_none());
        assert_eq!(ran.load(Ordering::SeqCst), 103);
        // The stand-ins left run nothing.
        while let Some(stand_in) = pool.pop_front() {
            stand_in();
        }
        assert_eq!(ran.load(Ordering::SeqCst), 103);
        assert!(other.take().is_none());
    }
}
