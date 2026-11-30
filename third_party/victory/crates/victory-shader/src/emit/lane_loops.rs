//! A per-lane branch's region takes in the whole of a loop whose passes it splits
//! (`VICTORY_LANE_LOOP_REGIONS=1`, off by default; part of the translation).
//!
//! A branch's region is the blocks reachable from it that do not post-dominate it. In a loop
//! where the branch sends some lanes round again, or out, the blocks of the next pass
//! post-dominate it and so were taken as run by every lane: the two 32-lane halves of a
//! console wave were made to meet (exchange, barrier) there although a lane that left, or went
//! round early, is not with the others. Night streets showed it as blue floating blocks beside
//! lamps and signs that grew over minutes. After vilocity `c8c9e804`, from ProjectLeonida/mandy
//! #2662 (zmasi, GPL-3.0).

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

/// Loop bodies by header: for each edge back to a block no later in reverse postorder, the
/// blocks that reach the edge's source backwards and that the header reaches (on an
/// irreducible graph too, without the entry), merged for the edges sharing a header.
pub(super) fn bodies(succ: &[Vec<usize>]) -> Vec<Option<Vec<bool>>> {
    let n = succ.len();
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (b, s) in succ.iter().enumerate() {
        for &t in s {
            preds[t].push(b);
        }
    }
    let mut rpo = vec![usize::MAX; n];
    if n > 0 {
        let (mut seen, mut post, mut frames) = (
            vec![false; n],
            Vec::with_capacity(n),
            vec![(0usize, 0usize)],
        );
        seen[0] = true;
        while let Some((b, next)) = frames.last_mut() {
            if let Some(&t) = succ[*b].get(*next) {
                *next += 1;
                if !seen[t] {
                    seen[t] = true;
                    frames.push((t, 0));
                }
            } else {
                post.push(*b);
                frames.pop();
            }
        }
        for (k, &b) in post.iter().rev().enumerate() {
            rpo[b] = k;
        }
    }
    let mut reach_by_head: Vec<Option<Vec<bool>>> = vec![None; n];
    let mut body_of: Vec<Option<Vec<bool>>> = vec![None; n];
    for latch in (0..n).filter(|&b| rpo[b] != usize::MAX) {
        for &head in succ[latch].iter().filter(|&&h| rpo[h] <= rpo[latch]) {
            let reach = reach_by_head[head].get_or_insert_with(|| {
                let mut r = vec![false; n];
                let mut stack = vec![head];
                r[head] = true;
                while let Some(u) = stack.pop() {
                    for &v in &succ[u] {
                        if !r[v] {
                            r[v] = true;
                            stack.push(v);
                        }
                    }
                }
                r
            });
            if !reach[latch] {
                continue;
            }
            let body = body_of[head].get_or_insert_with(|| vec![false; n]);
            body[head] = true;
            let mut stack = vec![latch];
            while let Some(b) = stack.pop() {
                if !body[b] {
                    body[b] = true;
                    stack.extend(
                        preds[b]
                            .iter()
                            .copied()
                            .filter(|&q| rpo[q] != usize::MAX && reach[q]),
                    );
                }
            }
        }
    }
    body_of
}

/// The region of the lane branch in block `d`: the blocks reachable from it that do not
/// post-dominate it (`pdom`), and with [`on`] the whole of each loop around it whose passes it
/// splits (it leads back to the header or out of the loop, or a block of its region does),
/// again until no loop is added. `bodies` is [`bodies`] of `succ`, needed only with [`on`].
pub(super) fn region(
    succ: &[Vec<usize>],
    pdom: &[Vec<u64>],
    d: usize,
    bodies: Option<&[Option<Vec<bool>>]>,
) -> Vec<bool> {
    let n = succ.len();
    let mut seen = vec![false; n];
    let mut whole = vec![false; n];
    let mut stack: Vec<usize> = succ[d].clone();
    loop {
        while let Some(b) = stack.pop() {
            if seen[b] || pdom[d][b / 64] >> (b % 64) & 1 == 1 {
                continue;
            }
            seen[b] = true;
            stack.extend(succ[b].iter().copied());
        }
        let Some(bodies) = bodies else { break };
        let mut grew = false;
        for (head, body) in bodies.iter().enumerate() {
            let Some(body) = body else { continue };
            if whole[head] || !body[d] {
                continue;
            }
            let splits = |b: usize| succ[b].contains(&head) || succ[b].iter().any(|&t| !body[t]);
            if seen[head] || splits(d) || (0..n).any(|b| seen[b] && (!body[b] || splits(b))) {
                whole[head] = true;
                grew = true;
                for b in 0..n {
                    if body[b] && !seen[b] {
                        seen[b] = true;
                        stack.extend(succ[b].iter().copied());
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }
    seen
}

/// After vilocity `c8c9e804` (from ProjectLeonida/mandy #2662, zmasi, GPL-3.0): the blocks
/// every lane runs leave out the whole of a loop whose passes a per-lane branch splits; a
/// branch that joins again inside the loop, or an inner loop that does, leaves the outer loop
/// alone.
#[cfg(test)]
mod tests {
    use super::super::halves::{all_lane_blocks, branches_around};
    use crate::structure::{self, Bool, LaneExit, Structured};

    fn with_switch<T>(on: bool, f: impl FnOnce() -> T) -> T {
        let was = super::HERE.replace(Some(on));
        let out = f();
        super::HERE.set(was);
        out
    }

    /// A loop each lane leaves on its own: v5 counts up to the lane's v7 = (v0 & 7) + 1.
    fn per_lane_loop() -> (Structured, usize) {
        let words = [
            0x360E_0087u32, // v_and_b32 v7, 7, v0
            0x4A0E_0E81,    // v_add_nc_u32 v7, 1, v7
            0x7E0A_0280,    // v_mov_b32 v5, 0
            0xBE8E_047E,    // s_mov_b64 s[14:15], exec
            0x4A0A_0A81,    // loop: v_add_nc_u32 v5, 1, v5
            0x7DA8_0B07,    // v_cmpx_gt_u32 exec, v7, v5
            0xBF89_FFFD,    // s_cbranch_execnz loop
            0xBEFE_040E,    // s_mov_b64 exec, s[14:15]
            0xBF81_0000,    // s_endpgm
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let p = crate::ir::build(&code, true, 256).expect("build");
        let st = structure::structure(&p).expect("structure");
        let latch = (0..p.blocks.len())
            .find(|&b| p.blocks[b].insts.last().is_some_and(|i| i.name() == "s_cbranch_execnz"))
            .expect("the loop's branch");
        (st, latch)
    }

    fn with(st: &Structured, exits: Vec<LaneExit>, wave_any: Vec<Option<bool>>) -> Structured {
        let mut s = st.clone();
        s.wide.clear();
        s.host_wide.clear();
        s.exits = exits;
        s.wave_any = wave_any;
        s
    }

    fn branch(when: Bool, taken: usize, not_taken: usize) -> LaneExit {
        LaneExit::Branch { when, taken, not_taken }
    }

    #[test]
    fn a_loop_a_lane_branch_splits_is_not_run_by_every_lane() {
        let (st, latch) = per_lane_loop();
        // Off: as before, the loop post-dominates its own branch and counts as run by all.
        let before = with_switch(false, || all_lane_blocks(&st)).expect("all_lane_blocks");
        assert!(before[latch], "switch off: B{latch} as before");
        with_switch(true, || cases(&st, latch));
    }

    fn cases(st: &Structured, latch: usize) {
        let all = all_lane_blocks(st).expect("all_lane_blocks");
        assert!(!all[latch], "the loop B{latch} is run again by the lanes still in it");
        assert!(all[0], "the entry");
        let LaneExit::Branch { when: lane, .. } = st.exits[latch] else {
            panic!("a per-lane branch");
        };
        // two ways into a loop {1, 2} (irreducible), the lane branch closing it in 2
        for (taken, not_taken) in [(1, 2), (2, 1)] {
            let irr = with(
                st,
                vec![branch(Bool::TRUE, taken, not_taken), LaneExit::Jump(2), branch(lane, 1, 3), LaneExit::End],
                vec![None; 4],
            );
            assert_eq!(all_lane_blocks(&irr), Some(vec![true, false, false, true]), "irreducible ({taken}, {not_taken})");
            assert_eq!(branches_around(&irr, &[0]), Some(vec![]));
        }
        // a per-lane continue by way of another block (2 -> 6 -> 1) before the loop's latch (4)
        let tramp = with(
            st,
            vec![
                LaneExit::Jump(1),
                LaneExit::Jump(2),
                branch(lane, 6, 3),
                LaneExit::Jump(4),
                branch(Bool::TRUE, 1, 5),
                LaneExit::End,
                LaneExit::Jump(1),
            ],
            vec![None; 7],
        );
        assert_eq!(all_lane_blocks(&tramp), Some(vec![true, false, false, false, false, true, false]));
        // a per-lane continue to the shared latch (2 -> 4), skipping 3, which post-dominates 2
        let shared = with(
            st,
            vec![LaneExit::Jump(1), LaneExit::Jump(2), branch(lane, 4, 3), branch(Bool::TRUE, 4, 5), LaneExit::Jump(1), LaneExit::End],
            vec![None, None, Some(false), None, None, None],
        );
        assert_eq!(all_lane_blocks(&shared), Some(vec![true, false, false, false, false, true]));
        assert_eq!(branches_around(&shared, &[3]), Some(vec![2]));
        // a break guarded by a uniform test inside the lane branch's region (2 -> 3 -> 6)
        let guarded = with(
            st,
            vec![
                LaneExit::Jump(1),
                LaneExit::Jump(2),
                branch(lane, 3, 4),
                branch(Bool::TRUE, 6, 4),
                LaneExit::Jump(5),
                branch(Bool::TRUE, 1, 6),
                LaneExit::End,
            ],
            vec![None, None, Some(false), None, None, None, None],
        );
        assert_eq!(all_lane_blocks(&guarded), Some(vec![true, false, false, false, false, false, true]));
        assert_eq!(branches_around(&guarded, &[2]), Some(vec![2]));
        // an if/else joining again inside a uniform loop: only its arms
        let diamond = with(
            st,
            vec![
                LaneExit::Jump(1),
                LaneExit::Jump(2),
                branch(lane, 3, 4),
                LaneExit::Jump(5),
                LaneExit::Jump(5),
                branch(Bool::TRUE, 1, 6),
                LaneExit::End,
            ],
            vec![None; 7],
        );
        assert_eq!(all_lane_blocks(&diamond), Some(vec![true, true, true, false, false, true, true]));
        // a per-lane inner loop {2, 3} inside a uniform outer loop: only the inner loop
        let nested = with(
            st,
            vec![
                LaneExit::Jump(1),
                LaneExit::Jump(2),
                LaneExit::Jump(3),
                branch(lane, 2, 4),
                LaneExit::Jump(5),
                branch(Bool::TRUE, 1, 6),
                LaneExit::End,
            ],
            vec![None; 7],
        );
        assert_eq!(all_lane_blocks(&nested), Some(vec![true, true, false, false, true, true, true]));
    }
}
