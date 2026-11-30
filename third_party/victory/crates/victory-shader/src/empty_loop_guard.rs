//! A skip around a loop that, entered with no lane, never ends stays (`VICTORY_EMPTY_LOOP_GUARD`).
//!
//! `ir::without_skips` leaves out `s_cbranch_execz` skips so that every lane walks the region.
//! A lane group that had skipped then runs the region with EXEC empty. A loop in it whose exit
//! needs a lane (`v_cmp` then `s_cbranch_vccz` back: with no lane VCC stays clear and the
//! branch always goes round) or a scalar test of values no lane made (a first-lane read of an
//! inactive lane) then goes round until the translation's round limit or the watchdog stops it.
//! Here, with EXEC taken as empty through the region, each block's exit is followed where that
//! decides it (`s_cbranch_execz`/`execnz`, and `s_cbranch_vccz`/`vccnz` on a mask a vector
//! comparison wrote, which no lane sets); `2` follows both ways elsewhere, `1` stops there. A
//! cycle among the region's blocks keeps the skip. `2` sends the title's top program
//! (`1f1fbd86759b3da2`) to no 32-lane form at all (refused), so only `1` is for play. After foxhound PR #70 (Yoshi-233, GPL-3.0), which keeps the guard in
//! the same case in its own form of `without_skips`.

use std::cell::Cell;

use crate::ir::{Exit, Program, Reg, VCC};

thread_local! {
    static HERE: Cell<Option<u8>> = const { Cell::new(None) };
}

/// `VICTORY_EMPTY_LOOP_GUARD`: `1` keeps the skip around a loop proven to go round for ever
/// with no lane (every exit on the way decided by the empty EXEC); `2` also around a loop
/// whose exit is not decided by it (foxhound's rule: a scalar test of values no lane made).
/// `0` or unset: off. Part of the translation.
pub(crate) fn mode() -> u8 {
    if let Some(m) = HERE.get() {
        return m;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_EMPTY_LOOP_GUARD").as_deref().map(str::trim) {
        Ok("1") => 1,
        Ok("2") => 2,
        _ => 0,
    })
}

/// `f` with the switch set to `mode` on this thread (tests).
#[cfg(test)]
pub(crate) fn with<T>(mode: u8, f: impl FnOnce() -> T) -> T {
    let was = HERE.replace(Some(mode));
    let out = f();
    HERE.set(was);
    out
}

/// Whether the region `inside`, entered at `first` with EXEC empty, can go round for ever
/// (`proven`: only along exits the empty EXEC decides).
pub(crate) fn stalls(p: &Program, inside: &[bool], first: usize, proven: bool) -> bool {
    let n = p.blocks.len();
    // A mask a vector comparison wrote holds no lane when no lane runs.
    let cleared_by_compare = |x: usize| {
        let Some(last) = p.blocks[x].insts.last() else {
            return false;
        };
        let read: Vec<_> = last
            .reads
            .iter()
            .filter(|r| matches!(r.0, Reg::S(c) if c == VCC || c == VCC + 1))
            .collect();
        !read.is_empty()
            && read.iter().all(|r| {
                p.blocks
                    .iter()
                    .flat_map(|b| &b.insts)
                    .find(|i| i.writes.iter().any(|w| w.1 == r.1))
                    .is_some_and(|i| i.name().starts_with("v_cmp"))
            })
    };
    let next = |x: usize| -> Vec<usize> {
        let block = &p.blocks[x];
        let ways = match block.exit {
            Exit::Branch { taken, not_taken } => match block.insts.last().map(|i| i.name()) {
                Some("s_cbranch_execz") => vec![taken],
                Some("s_cbranch_execnz") => vec![not_taken],
                Some("s_cbranch_vccz") if cleared_by_compare(x) => vec![taken],
                Some("s_cbranch_vccnz") if cleared_by_compare(x) => vec![not_taken],
                _ if proven => Vec::new(),
                _ => vec![taken, not_taken],
            },
            exit => exit.successors(),
        };
        ways.into_iter().filter(|&y| y < n && inside[y]).collect()
    };
    // (0: not seen, 1: on the path, 2: done)
    let mut state = vec![0u8; n];
    let mut work = vec![(first, false)];
    while let Some((x, leaving)) = work.pop() {
        if leaving {
            state[x] = 2;
            continue;
        }
        match state[x] {
            1 => return true,
            2 => continue,
            _ => {}
        }
        state[x] = 1;
        work.push((x, true));
        for y in next(x) {
            if state[y] == 1 {
                return true;
            }
            if state[y] == 0 {
                work.push((y, false));
            }
        }
    }
    false
}
