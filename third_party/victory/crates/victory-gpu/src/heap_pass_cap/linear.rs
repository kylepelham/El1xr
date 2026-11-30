//! (heappass, #481; round 12) `VICTORY_HEAP_CAP_LINEAR=1` (Live, off by default): the sorted
//! cut ([`super::cut_sorted`]) without its three sorts. The carry is kept sorted by slot and
//! `due` comes sorted, so they are merged; the oldest slots to take are found by selection
//! (each slot is once, so `(pass, slot)` keys are distinct), and what is left keeps its slot
//! order. Same slots taken and left, in the same order, as the sorted cut (tests).
//!
//! At the dock with `VICTORY_HEAP_PASS_ASIDE=1` the cut was 14-18 ms of the aside pass's
//! 19-21 ms, with 17,000-42,000 slots carried (round 11).

static ON: victory_core::settings::Live =
    victory_core::settings::Live::flag("VICTORY_HEAP_CAP_LINEAR");

#[cfg(test)]
thread_local! {
    pub(super) static TEST_ON: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ON.get() {
        return on;
    }
    ON.get_bool()
}

/// `a` and `b`, each sorted by slot, into one sorted by slot; a slot in both keeps the entry
/// of the older pass.
fn merge(a: Vec<(u32, u64)>, b: Vec<(u32, u64)>) -> Vec<(u32, u64)> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut a, mut b) = (a.into_iter().peekable(), b.into_iter().peekable());
    loop {
        let next = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => {
                if (x.0, x.1) <= (y.0, y.1) {
                    a.next()
                } else {
                    b.next()
                }
            }
            (Some(_), None) => a.next(),
            (None, Some(_)) => b.next(),
            (None, None) => break,
        }
        .expect("peeked");
        if out.last().is_some_and(|l: &(u32, u64)| l.0 == next.0) {
            continue;
        }
        out.push(next);
    }
    out
}

/// Of `v` (in slot order), the `n` that waited longest (then by slot), out, in slot order;
/// the rest stays in `v` in slot order.
fn take_oldest(v: &mut Vec<(u32, u64)>, n: usize) -> Vec<(u32, u64)> {
    if n == 0 {
        return Vec::new();
    }
    if n >= v.len() {
        return std::mem::take(v);
    }
    let mut keys: Vec<(u64, u32)> = v.iter().map(|&(s, at)| (at, s)).collect();
    let (_, &mut bound, _) = keys.select_nth_unstable(n - 1);
    let (taken, rest): (Vec<_>, Vec<_>) = v.drain(..).partition(|&(s, at)| (at, s) <= bound);
    *v = rest;
    taken
}

/// [`super::cut_sorted`] in linear time.
pub(super) fn cut(
    carry_in: &mut Vec<(u32, u64)>,
    passes: &mut u64,
    due: Vec<u32>,
    left_to_draws: impl Fn(u32) -> bool,
    cap: u64,
    index_all_now: bool,
) -> Vec<u32> {
    if cap == 0 && carry_in.is_empty() {
        return due;
    }
    *passes += 1;
    let now = *passes;
    let mut fresh: Vec<(u32, u64)> = due.into_iter().map(|s| (s, now)).collect();
    // `due` comes sorted; a caller that does not keep that only costs a sort.
    if !fresh.is_sorted() {
        fresh.sort_unstable();
    }
    let all = if carry_in.is_empty() {
        merge(fresh, Vec::new())
    } else {
        merge(std::mem::take(carry_in), fresh)
    };
    if cap == 0 || all.len() as u64 <= cap {
        return all.into_iter().map(|e| e.0).collect();
    }
    let (mut taken, mut tabled): (Vec<(u32, u64)>, Vec<(u32, u64)>) =
        all.into_iter().partition(|&(s, _)| !left_to_draws(s));
    let cap = cap as usize;
    let mut index_left = Vec::new();
    if taken.len() > cap {
        if !index_all_now {
            let first = take_oldest(&mut taken, cap);
            index_left = std::mem::replace(&mut taken, first);
        }
    } else {
        let room = cap - taken.len();
        let more = take_oldest(&mut tabled, room);
        taken = merge(taken, more);
    }
    let oldest = |v: &[(u32, u64)]| v.iter().map(|e| now - e.1).max().unwrap_or(0);
    super::note(super::Note {
        taken: taken.len(),
        left: tabled.len() + index_left.len(),
        index_left: index_left.len(),
        index_oldest: oldest(&index_left),
        oldest: oldest(&tabled).max(oldest(&index_left)),
    });
    *carry_in = merge(index_left, tabled);
    taken.into_iter().map(|e| e.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator, so the tests need no crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_HEAP_CAP_LINEAR", "1", on, false, true);
    }

    #[test]
    fn merging_keeps_slot_order_and_the_older_pass() {
        let a = vec![(1, 3), (4, 3), (9, 3)];
        let b = vec![(2, 7), (4, 7), (10, 7)];
        assert_eq!(merge(a, b), vec![(1, 3), (2, 7), (4, 3), (9, 3), (10, 7)]);
    }

    #[test]
    fn the_oldest_are_taken_and_the_rest_keep_slot_order() {
        let mut v = vec![(1, 5), (2, 1), (3, 5), (4, 2), (5, 1), (6, 9)];
        let taken = take_oldest(&mut v, 3);
        assert_eq!(taken, vec![(2, 1), (4, 2), (5, 1)]);
        assert_eq!(v, vec![(1, 5), (3, 5), (6, 9)]);
        // Ties of pass go by slot.
        let mut v = vec![(1, 5), (3, 5), (6, 5)];
        assert_eq!(take_oldest(&mut v, 2), vec![(1, 5), (3, 5)]);
        assert_eq!(v, vec![(6, 5)]);
    }

    /// Against the sorted cut, pass after pass, over random due sets, table marks, caps and
    /// both index rules: the same slots taken, in the same order, and the same carry.
    #[test]
    fn it_cuts_as_the_sorted_cut_does() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for round in 0..40 {
            let index_all = round % 2 == 0;
            let cap = [1, 7, 64, 300][round % 4];
            let (mut ca, mut pa) = (Vec::new(), 0u64);
            let (mut cb, mut pb) = (Vec::new(), 0u64);
            for pass in 0..30 {
                let n = (rng.next() % 600) as usize;
                let mut due: Vec<u32> = (0..n).map(|_| (rng.next() % 2000) as u32).collect();
                due.sort_unstable();
                due.dedup();
                let salt = rng.next();
                let tabled = move |s: u32| (u64::from(s) ^ salt) % 3 != 0;
                let want = super::super::cut_sorted_with(
                    &mut ca,
                    &mut pa,
                    due.clone(),
                    tabled,
                    cap,
                    index_all,
                );
                let got = cut(&mut cb, &mut pb, due, tabled, cap, index_all);
                assert_eq!(got, want, "round {round} pass {pass}");
                assert_eq!(cb, ca, "carry, round {round} pass {pass}");
                assert_eq!(pb, pa);
            }
        }
    }

    /// At game sizes (round 11: about 40,000 carried, 2,000-5,000 due, cap 2048): the
    /// linear cut against the sorted one. Run by hand: `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn cut_times_at_game_sizes() {
        let mut rng = Rng(7);
        let (mut ca, mut pa) = (Vec::new(), 0u64);
        let (mut cb, mut pb) = (Vec::new(), 0u64);
        let (mut ta, mut tb) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        for _ in 0..50 {
            let mut due: Vec<u32> = (0..6000).map(|_| (rng.next() % 300_000) as u32).collect();
            due.sort_unstable();
            due.dedup();
            let tabled = |s: u32| s % 5 != 0;
            let t = std::time::Instant::now();
            let want =
                super::super::cut_sorted_with(&mut ca, &mut pa, due.clone(), tabled, 2048, true);
            ta += t.elapsed();
            let t = std::time::Instant::now();
            let got = cut(&mut cb, &mut pb, due, tabled, 2048, true);
            tb += t.elapsed();
            assert_eq!(got, want);
        }
        println!(
            "carry {}: sorted {:?} a pass, linear {:?} a pass",
            ca.len(),
            ta / 50,
            tb / 50
        );
    }
}
