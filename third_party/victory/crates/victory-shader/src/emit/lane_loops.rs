//! A per-lane branch's region takes in the whole of a loop whose passes it splits
//! (`VICTORY_LANE_LOOP_REGIONS=1`, off by default; part of the translation).
//!
//! A branch's region is the blocks reachable from it that do not post-dominate it. In a loop
//! where the branch sends some lanes round again, or out, the blocks of the next pass
//! post-dominate it and so were taken as run by every lane: the two 32-lane halves of a
//! console wave were made to meet (exchange, barrier) there although a lane that left, or went
//! round early, is not with the others. The rule is ProjectLeonida/mandy #2662's (zmasi,
//! GPL-3.0), written here for this tree; vilocity `c8c9e804` reported that it clears the blue
//! floating blocks beside lamps and signs at night.

/// `VICTORY_LANE_LOOP_REGIONS=1` (off by default).
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = HERE.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_LANE_LOOP_REGIONS").is_ok_and(|v| v.trim() == "1"))
}

#[cfg(test)]
thread_local! {
    /// For a test's thread alone: [`on`].
    pub(super) static HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Each block's place in a reverse postorder from block 0; `None` where 0 does not reach it.
fn order(succ: &[Vec<usize>]) -> Vec<Option<usize>> {
    let n = succ.len();
    let mut place = vec![None; n];
    if n == 0 {
        return place;
    }
    let mut finished = Vec::with_capacity(n);
    let mut entered = vec![false; n];
    // (block, how many of its successors were looked at)
    let mut path = vec![(0usize, 0usize)];
    entered[0] = true;
    while let Some(top) = path.last_mut() {
        let (b, k) = *top;
        match succ[b].get(k) {
            Some(&t) => {
                top.1 += 1;
                if !entered[t] {
                    entered[t] = true;
                    path.push((t, 0));
                }
            }
            None => {
                finished.push(b);
                path.pop();
            }
        }
    }
    for (rank, b) in finished.into_iter().rev().enumerate() {
        place[b] = Some(rank);
    }
    place
}

/// Blocks `from` reaches (itself included).
fn reached_from(succ: &[Vec<usize>], from: usize) -> Vec<bool> {
    let mut out = vec![false; succ.len()];
    out[from] = true;
    let mut todo = vec![from];
    while let Some(b) = todo.pop() {
        for &t in &succ[b] {
            if !out[t] {
                out[t] = true;
                todo.push(t);
            }
        }
    }
    out
}

/// Per header, the blocks of its loop: for every edge `tail -> header` that does not go
/// forward in [`order`], the blocks that reach `tail` without leaving what `header` reaches,
/// so an irreducible loop takes no block before it either; edges to one header add up.
pub(super) fn bodies(succ: &[Vec<usize>]) -> Vec<Option<Vec<bool>>> {
    let n = succ.len();
    let place = order(succ);
    let mut preds = vec![Vec::new(); n];
    for (b, ts) in succ.iter().enumerate() {
        for &t in ts {
            preds[t].push(b);
        }
    }
    let mut out: Vec<Option<Vec<bool>>> = vec![None; n];
    let mut under: Vec<Option<Vec<bool>>> = vec![None; n];
    for tail in 0..n {
        let Some(at) = place[tail] else { continue };
        for &header in &succ[tail] {
            if place[header].is_none_or(|h| h > at) {
                continue;
            }
            let inside = under[header].get_or_insert_with(|| reached_from(succ, header));
            if !inside[tail] {
                continue;
            }
            let body = out[header].get_or_insert_with(|| vec![false; n]);
            body[header] = true;
            let mut todo = vec![tail];
            while let Some(b) = todo.pop() {
                if body[b] {
                    continue;
                }
                body[b] = true;
                todo.extend(preds[b].iter().copied().filter(|&q| place[q].is_some() && inside[q]));
            }
        }
    }
    out
}

/// Whether a lane leaving block `b` can start the loop of `header` (`body`) again or leave it.
fn splits(succ: &[Vec<usize>], body: &[bool], header: usize, b: usize) -> bool {
    succ[b].iter().any(|&t| t == header || !body[t])
}

/// The region of the lane branch in block `d`: the blocks reachable from it that do not
/// post-dominate it (`pdom`); with `bodies` ([`bodies`], under [`on`]) also every loop around
/// `d` that its region splits (it holds the header, a block outside the loop, or a block that
/// [`splits`] it; `d` itself counts), added whole and followed until nothing more is added.
pub(super) fn region(
    succ: &[Vec<usize>],
    pdom: &[Vec<u64>],
    d: usize,
    bodies: Option<&[Option<Vec<bool>>]>,
) -> Vec<bool> {
    let n = succ.len();
    let post_dominates = |b: usize| pdom[d][b / 64] >> (b % 64) & 1 == 1;
    let mut inside = vec![false; n];
    let mut taken = vec![false; n];
    let mut todo: Vec<usize> = succ[d].clone();
    loop {
        while let Some(b) = todo.pop() {
            if !inside[b] && !post_dominates(b) {
                inside[b] = true;
                todo.extend_from_slice(&succ[b]);
            }
        }
        let Some(bodies) = bodies else { return inside };
        let mut more = false;
        for (header, body) in bodies.iter().enumerate() {
            let Some(body) = body.as_deref().filter(|body| body[d] && !taken[header]) else {
                continue;
            };
            let split = inside[header]
                || splits(succ, body, header, d)
                || (0..n).any(|b| inside[b] && (!body[b] || splits(succ, body, header, b)));
            if !split {
                continue;
            }
            taken[header] = true;
            more = true;
            for b in 0..n {
                if body[b] && !inside[b] {
                    inside[b] = true;
                    todo.extend_from_slice(&succ[b]);
                }
            }
        }
        if !more {
            return inside;
        }
    }
}

/// The blocks every lane runs leave out the whole of a loop whose passes a per-lane branch
/// splits; a branch that joins again inside the loop, or an inner loop that does, leaves the
/// outer loop alone.
#[cfg(test)]
mod tests {
    use super::super::halves::{all_lane_blocks, branches_around};
    use crate::structure::{self, Bool, LaneExit, Structured};

    /// `f` with [`super::on`] set to `on` on this thread.
    fn switched<T>(on: bool, f: impl FnOnce() -> T) -> T {
        let was = super::HERE.replace(Some(on));
        let out = f();
        super::HERE.set(was);
        out
    }

    /// A real program's structure, with a loop each lane leaves after its own count of passes
    /// ((v0 & 7) + 1), and the block of its per-lane latch.
    fn counted() -> (Structured, usize) {
        let words: [u32; 9] = [
            0x360E_0087, // v_and_b32 v7, 7, v0
            0x4A0E_0E81, // v_add_nc_u32 v7, 1, v7
            0x7E0A_0280, // v_mov_b32 v5, 0
            0xBE8E_047E, // s_mov_b64 s[14:15], exec
            0x4A0A_0A81, // v_add_nc_u32 v5, 1, v5
            0x7DA8_0B07, // v_cmpx_gt_u32 exec, v7, v5
            0xBF89_FFFD, // s_cbranch_execnz back two
            0xBEFE_040E, // s_mov_b64 exec, s[14:15]
            0xBF81_0000, // s_endpgm
        ];
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let program = crate::ir::build(&bytes, true, 256).expect("build");
        let st = structure::structure(&program).expect("structure");
        let latch = program
            .blocks
            .iter()
            .position(|b| b.insts.last().is_some_and(|i| i.name() == "s_cbranch_execnz"))
            .expect("latch");
        (st, latch)
    }

    /// One edge list per block: `J(t)`, `L(t, f)` (a per-lane branch), `U(t, f)` (uniform), `E`.
    #[derive(Clone, Copy)]
    enum Edge {
        J(usize),
        L(usize, usize),
        U(usize, usize),
        E,
    }

    /// `base` with the exits `edges` (per-lane branches on `lane`) and no wave-wide branch.
    fn shaped(base: &Structured, lane: Bool, edges: &[Edge], any: &[(usize, bool)]) -> Structured {
        let mut st = base.clone();
        st.wide.clear();
        st.host_wide.clear();
        st.exits = edges
            .iter()
            .map(|&e| match e {
                Edge::J(t) => LaneExit::Jump(t),
                Edge::L(taken, not_taken) => LaneExit::Branch { when: lane, taken, not_taken },
                Edge::U(taken, not_taken) => LaneExit::Branch { when: Bool::TRUE, taken, not_taken },
                Edge::E => LaneExit::End,
            })
            .collect();
        st.wave_any = vec![None; edges.len()];
        for &(b, v) in any {
            st.wave_any[b] = Some(v);
        }
        st
    }

    #[test]
    fn a_loop_a_lane_branch_splits_is_not_run_by_every_lane() {
        use Edge::{E, J, L, U};
        let (st, latch) = counted();
        let off = switched(false, || all_lane_blocks(&st)).expect("regions");
        assert!(off[latch], "switch off: the loop counts as run by every lane, as before");
        switched(true, || {
            let all = all_lane_blocks(&st).expect("regions");
            assert!(all[0] && !all[latch], "the per-lane loop B{latch} is not run by every lane");
            let LaneExit::Branch { when: lane, .. } = st.exits[latch] else { panic!("lane branch") };
            // (exits, wave_any, blocks every lane runs, `needs` and the branches around them)
            type Case<'a> = (&'a str, Vec<Edge>, Vec<(usize, bool)>, Vec<bool>, Option<(Vec<usize>, Vec<usize>)>);
            let (t, f) = (true, false);
            let cases: Vec<Case> = vec![
                ("entered at 1", vec![U(1, 2), J(2), L(1, 3), E], vec![], vec![t, f, f, t], Some((vec![0], vec![]))),
                ("entered at 2", vec![U(2, 1), J(2), L(1, 3), E], vec![], vec![t, f, f, t], Some((vec![0], vec![]))),
                ("continue through 6", vec![J(1), J(2), L(6, 3), J(4), U(1, 5), E, J(1)], vec![], vec![t, f, f, f, f, t, f], None),
                ("continue to the latch", vec![J(1), J(2), L(4, 3), U(4, 5), J(1), E], vec![(2, f)], vec![t, f, f, f, f, t], Some((vec![3], vec![2]))),
                ("guarded break", vec![J(1), J(2), L(3, 4), U(6, 4), J(5), U(1, 6), E], vec![(2, f)], vec![t, f, f, f, f, f, t], Some((vec![2], vec![2]))),
                ("if/else in a loop", vec![J(1), J(2), L(3, 4), J(5), J(5), U(1, 6), E], vec![], vec![t, t, t, f, f, t, t], None),
                ("inner lane loop", vec![J(1), J(2), J(3), L(2, 4), J(5), U(1, 6), E], vec![], vec![t, t, f, f, t, t, t], None),
            ];
            for (name, edges, any, want, around) in cases {
                let s = shaped(&st, lane, &edges, &any);
                assert_eq!(all_lane_blocks(&s), Some(want), "{name}");
                if let Some((needs, branches)) = around {
                    assert_eq!(branches_around(&s, &needs), Some(branches), "{name}");
                }
            }
        });
    }
}
