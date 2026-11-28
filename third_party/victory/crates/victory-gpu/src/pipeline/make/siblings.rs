//! (hangsafe, #78) `VICTORY_PIPELINE_SIBLINGS=<N>` (live, 0 off by default,
//! 128 suggested): a compute pipeline the title created that is not on the
//! early list (`super::super::library::wanted_early`: no earlier run
//! dispatched it) is queued when the workers run dry (the early list made,
//! after load) if a compute pipeline of the same program (the container's
//! `_Wrapped` name) is on that list and the title created at most N
//! pipelines of that program.
//!
//! Part AB `06_b0` f1145: a 2.17 s world frame, 2.11 s of it `pipeline wait`
//! (2x). The two pipelines were `CS_InterpolateStrands_94d04887_Wrapped`
//! `cb31a20c7aeafb86` and `a3e722830cfa55fe`: created and translated at load
//! (18:58:12) but never dispatched in an earlier run, so not on the early
//! list, and made only at their first dispatch (1.85 s and 0.26 s of a cold
//! driver compile, the workers otherwise idle). Their sibling
//! `ac4c69f7c2aaa95a` (another variant of the same program) was on the list
//! and made at 18:58:14. The runs after it (`07_bw`, `08_st`, `09_b0b`) had
//! all three on the list and made at boot. The workers first ran dry at
//! 18:58:14 and the world began at 18:58:36: a minute before f1145.
//!
//! `VICTORY_PIPELINE_EAGER` (every pipeline at creation) was dropped in
//! batch 4 for the CPU it took making pipelines never drawn. The title
//! creates 2,727 compute pipelines and dispatches about 1,040; replayed on
//! `06_b0`, siblings without a cap would be 697 more in 23 programs, 497 of
//! them variants of three `CS_RaytracingResolve` programs of 244-275
//! pipelines each. With N = 128 those three are left out and 200 are made:
//! 54 `CS_InterpolateStrands` (80 created), the rest of programs of 2-38.
//! N = 64 leaves the strands out. They wait for idle workers (queued only
//! when the queue is empty, behind anything the title asks for later).
//!
//! The host pipeline is the same; only when it is made changes, so it is in
//! no cache key.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

use super::Pending;

/// The cap N (`VICTORY_PIPELINE_SIBLINGS`); 0 off.
pub(super) fn cap() -> u64 {
    static CAP: victory_core::settings::Live =
        victory_core::settings::Live::new("VICTORY_PIPELINE_SIBLINGS", |v| {
            v.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
        });
    CAP.get()
}

/// The compute pipelines the title created, by program name.
struct Groups<T> {
    by_name: HashMap<String, Group<T>>,
}

struct Group<T> {
    created: u64,
    listed: bool,
    waiting: Vec<Weak<T>>,
}

impl<T> Groups<T> {
    fn new() -> Self {
        Self {
            by_name: HashMap::new(),
        }
    }

    /// The title created `item` of program `name`, on the early list or not.
    fn created(&mut self, name: &str, listed: bool, item: &Arc<T>) {
        let group = self
            .by_name
            .entry(name.to_owned())
            .or_insert_with(|| Group {
                created: 0,
                listed: false,
                waiting: Vec::new(),
            });
        group.created += 1;
        if listed {
            group.listed = true;
        } else {
            group.waiting.push(Arc::downgrade(item));
        }
    }

    /// The waiting pipelines of programs with a listed one and at most
    /// `cap` created, taken; the rest stay.
    fn take(&mut self, cap: u64) -> Vec<Arc<T>> {
        let mut out = Vec::new();
        for group in self.by_name.values_mut() {
            if group.listed && group.created <= cap {
                out.extend(group.waiting.drain(..).filter_map(|w| w.upgrade()));
            }
        }
        out
    }
}

static GROUPS: Mutex<Option<Groups<Pending>>> = Mutex::new(None);

/// [queued as siblings, of them made before their first dispatch, still
/// being made at it].
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// At the title's creation of compute pipeline `p` (`listed`: on the early
/// list), with the switch on.
pub(super) fn created(p: &Arc<Pending>, listed: bool) {
    let Some(name) = p.shaders.first().map(|s| s.camera_name()) else {
        return;
    };
    let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
    groups
        .get_or_insert_with(Groups::new)
        .created(&name, listed, p);
}

/// With the workers' queue empty: the siblings to queue now.
pub(super) fn take(cap: u64) -> Vec<Arc<Pending>> {
    let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
    groups.as_mut().map_or_else(Vec::new, |g| g.take(cap))
}

/// `p` was queued as a sibling.
pub(super) fn queued(p: &Pending) {
    p.sibling.store(true, Relaxed);
    COUNTS[0].fetch_add(1, Relaxed);
}

/// At `p`'s first dispatch: whether it was made already.
pub(super) fn first_use(p: &Pending, made: bool) {
    if p.sibling.load(Relaxed) {
        COUNTS[if made { 1 } else { 2 }].fetch_add(1, Relaxed);
    }
}

pub(super) fn log() {
    let cap = cap();
    if cap == 0 {
        return;
    }
    let [queued, ready, late] = COUNTS.each_ref().map(|n| n.load(Relaxed));
    tracing::info!(
        cap,
        queued,
        used_ready = ready,
        used_late = late,
        "compute pipelines queued as siblings of an early one (VICTORY_PIPELINE_SIBLINGS)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 06_b0's case: the unlisted variants of a program with one listed are
    /// taken, whichever was created first; a program with more created than
    /// the cap is not, and one with none listed is not.
    #[test]
    fn variants_of_a_listed_small_program_are_taken() {
        let mut g = Groups::new();
        let (cb31, ac4c, a3e7, other) = (Arc::new(1), Arc::new(2), Arc::new(3), Arc::new(4));
        g.created("CS_InterpolateStrands", false, &cb31);
        g.created("CS_Other", false, &other);
        g.created("CS_InterpolateStrands", true, &ac4c);
        g.created("CS_InterpolateStrands", false, &a3e7);
        g.created("CS_RaytracingResolve", true, &Arc::new(99));
        let rt: Vec<_> = (10..20).map(Arc::new).collect();
        for r in &rt {
            g.created("CS_RaytracingResolve", false, r);
        }
        let mut taken: Vec<i32> = g.take(4).iter().map(|a| **a).collect();
        taken.sort_unstable();
        assert_eq!(taken, vec![1, 3], "the strands' two variants only");
        assert!(g.take(4).is_empty(), "taken once");
        let late = Arc::new(7);
        g.created("CS_InterpolateStrands", false, &late);
        assert_eq!(
            g.take(4).len(),
            1,
            "a variant created later, at the next drain"
        );
        assert_eq!(
            g.take(64).len(),
            10,
            "the resolves under a larger cap; never CS_Other"
        );
    }

    /// Off (cap 0) nothing is taken: 06_b0's two stay made at first dispatch.
    #[test]
    fn off_takes_nothing() {
        let mut g = Groups::new();
        let (cb31, ac4c) = (Arc::new(1), Arc::new(2));
        g.created("CS_InterpolateStrands", false, &cb31);
        g.created("CS_InterpolateStrands", true, &ac4c);
        assert!(g.take(0).is_empty());
        assert_eq!(g.take(64).len(), 1);
    }

    /// A variant the title let go is not kept alive or queued.
    #[test]
    fn a_dropped_variant_is_not_queued() {
        let mut g = Groups::new();
        let gone = Arc::new(1);
        g.created("CS_A", false, &gone);
        g.created("CS_A", true, &Arc::new(2));
        drop(gone);
        assert!(g.take(64).is_empty());
    }

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_PIPELINE_SIBLINGS", "64", cap, 0, 64);
    }
}
