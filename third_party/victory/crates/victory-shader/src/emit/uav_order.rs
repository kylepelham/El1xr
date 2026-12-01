//! `VICTORY_UAV_ORDER=1` (off by default; part of the shader cache key): a console wave64
//! compute program whose lanes write a UAV in one half of the wave and read it in the other
//! half without an `s_barrier` (the console's one wave keeps its own memory accesses in
//! order). Run as two host waves of 32 lanes (NVIDIA), the reading half can run before the
//! writing half: stale reads. On a 32-lane host a group barrier with a UAV fence
//! (`dx.op.barrier` mode `1 | 2`) goes before such a read where every thread of the group gets
//! there, and a UAV fence alone (mode 2, never a group wait) where not every thread does. On a
//! host with 64-lane waves the program asks for `WaveSize(64)` instead.
//!
//! Port of trustno1-coder/VIctory-NVIDIA PR #2421 (steven-seagull27), GPL-3.0-or-later.

use std::collections::{HashMap, HashSet};

use super::{Attr, Lower};
use crate::gfx10::Fields;
use crate::ir::Program;
use crate::native::{NativeProgram, ResourceType, RootType, StageIo, UsedResource};
use crate::resource::{Address, CODE, MEMORY, Resources, Role, Site, Source};
use crate::structure::{LaneExit, Structured};

#[cfg(test)]
thread_local! {
    /// A test's choice for [`on`], for its thread only.
    pub(in crate::emit) static TEST_UAV_ORDER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `VICTORY_UAV_ORDER=1`.
pub(super) fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_UAV_ORDER.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_UAV_ORDER").is_ok_and(|v| v.trim() == "1"))
}

/// Programs the switch ordered since the start (a census: `victory translate` prints it).
static ORDERED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// Whether this thread's last planned program was ordered ([`take_ordered`]).
    static LAST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// How many programs `VICTORY_UAV_ORDER=1` ordered (a barrier, a fence or `WaveSize(64)`) since
/// the start.
pub fn ordered_programs() -> u64 {
    ORDERED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether the last program this thread translated was ordered; clears it.
pub fn take_ordered() -> bool {
    LAST.replace(false)
}

fn note(needed: bool) {
    if needed {
        ORDERED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        LAST.set(true);
    }
}

/// Where the cross-half write-then-read ordering goes.
#[derive(Default)]
pub(super) struct UavOrder {
    /// Whether any UAV load is reachable after a UAV store or atomic (or a UAV atomic after a
    /// plain UAV store) without a group-wide `s_barrier` between.
    pub(super) needed: bool,
    /// `(block, inst)` sites every thread reaches: a group barrier with a UAV fence before.
    pub(super) before_inst: HashSet<(usize, usize)>,
    /// Blocks every thread reaches: a group barrier with a UAV fence before the exit into a
    /// block not every thread runs that can reach a UAV load or atomic.
    pub(super) before_exit: Vec<bool>,
    /// `(block, inst)` sites not every thread reaches: a UAV fence alone before.
    pub(super) fence_before_inst: HashSet<(usize, usize)>,
}

/// The plan for a program, and whether it asks for 64-lane waves (`host` with 64-lane waves).
/// Nothing unless the switch is on, the program is a wave64 compute program of more than 32
/// threads that writes UAVs, and the host's wave size is known (32, or 64 and more).
pub(super) fn plan(
    p: &Program,
    st: &Structured,
    native: &NativeProgram,
    res: &Resources,
    fence_only: &HashSet<usize>,
    writes_uavs: bool,
    host: u32,
) -> (UavOrder, bool) {
    let StageIo::Cs(cs) = native.io else {
        return (UavOrder::default(), false);
    };
    let group = cs.threads.iter().product::<u32>();
    if !(on() && writes_uavs && native.wave64 && group > 32 && (host >= 64 || host == 32)) {
        return (UavOrder::default(), false);
    }
    // (a loop closed by a plain jump can let a thread out early: no group waits then)
    let conv = if host == 32 && !cut_short(p, st) {
        let all = if group <= 64 {
            super::halves::all_lane_blocks(st)
        } else {
            super::halves::every_thread_blocks(st)
        };
        all.unwrap_or_default()
    } else {
        Vec::new()
    };
    let order = uav_order(p, st, native, res, &conv, fence_only);
    note(order.needed);
    if host >= 64 {
        return (UavOrder::default(), order.needed);
    }
    (order, false)
}

/// Whether a loop is closed by a plain jump (a back edge), out of which a lane may be cut at the
/// iteration limit.
fn cut_short(p: &Program, st: &Structured) -> bool {
    let order = crate::ir::reverse_postorder(&p.blocks);
    let mut place = vec![usize::MAX; p.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        place[b] = n;
    }
    let at = |b: usize| place.get(b).copied().unwrap_or(usize::MAX);
    st.exits
        .iter()
        .enumerate()
        .any(|(b, e)| matches!(*e, LaneExit::Jump(t) if at(b) != usize::MAX && at(t) <= at(b)))
}

fn used_kind_of<'a>(
    native: &'a NativeProgram,
    scalar: &HashMap<Site, Address>,
    src: &Source,
) -> Option<&'a UsedResource> {
    if let Source::Phi { args, .. } | Source::Select { args, .. } | Source::Lanes { args, .. } = src
    {
        return used_kind_of(native, scalar, args.first()?);
    }
    if let Source::LanePhi { args, .. } = src {
        return args
            .iter()
            .flatten()
            .find_map(|a| used_kind_of(native, scalar, a));
    }
    if let Source::Built { address, .. } = src {
        let rp = native.layout.get(address.param)?;
        return native
            .used
            .iter()
            .find(|u| u.root == RootType::Descriptor && u.user_data == rp.user_data);
    }
    let (Source::Loaded { load, first } | Source::Fetched { load, first }) = src else {
        return None;
    };
    let a = scalar.get(load)?;
    let rp = native.layout.get(a.param)?;
    if rp.root != RootType::Table {
        return None;
    }
    let dword = (a.offset / 4) + u32::from(*first);
    native
        .used
        .iter()
        .filter(|u| {
            u.root == RootType::Table
                && u.user_data == rp.user_data
                && u.table_offset_dwords <= dword
        })
        .max_by_key(|u| u.table_offset_dwords)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Read,
    Write,
    Atomic,
    Sync,
}

/// The UAV accesses and group-wide barriers of each block, in order.
fn accesses(
    p: &Program,
    native: &NativeProgram,
    res: &Resources,
    n: usize,
    fence_only: &HashSet<usize>,
) -> Vec<Vec<(usize, Op)>> {
    let scalar: HashMap<Site, Address> = res.scalar.iter().copied().collect();
    let descriptors: HashMap<(Site, bool), &Source> = res
        .descriptors
        .iter()
        .map(|d| ((d.site, d.role == Role::Sampler), &d.source))
        .collect();
    let is_uav = |site: Site| -> bool {
        descriptors
            .get(&(site, false))
            .copied()
            .and_then(|src| used_kind_of(native, &scalar, src))
            .is_some_and(|u| u.kind == ResourceType::Uav)
    };
    let mutable = |site: Site| {
        scalar.get(&site).is_some_and(|a| {
            if a.param == CODE {
                false
            } else if a.param == MEMORY {
                true
            } else {
                native.layout.get(a.param).is_some_and(|rp| {
                    native.used.iter().any(|u| {
                        u.root == RootType::Descriptor
                            && u.user_data == rp.user_data
                            && u.kind == ResourceType::Uav
                    })
                })
            }
        })
    };
    let mut ops: Vec<Vec<(usize, Op)>> = vec![Vec::new(); n];
    for (b, blk) in p.blocks.iter().enumerate().take(n) {
        for (i, inst) in blk.insts.iter().enumerate() {
            let name = inst.name();
            let op = match &inst.fields {
                Fields::Sopp { .. } if name == "s_barrier" && !fence_only.contains(&b) => {
                    Some(Op::Sync)
                }
                Fields::Buffer { lds: false, .. } => {
                    if name.contains("store") {
                        Some(Op::Write)
                    } else if name.contains("atomic") {
                        Some(Op::Atomic)
                    } else if (name.starts_with("buffer_load_")
                        || name.starts_with("tbuffer_load_"))
                        && is_uav((b, i))
                    {
                        Some(Op::Read)
                    } else {
                        None
                    }
                }
                Fields::Image { .. } => {
                    if name.starts_with("image_store") {
                        Some(Op::Write)
                    } else if name.starts_with("image_atomic_") {
                        Some(Op::Atomic)
                    } else if name.starts_with("image_load") && is_uav((b, i)) {
                        Some(Op::Read)
                    } else {
                        None
                    }
                }
                Fields::Flat { lds: false, .. } if name.starts_with("global_") => {
                    if name.starts_with("global_load_") {
                        mutable((b, i)).then_some(Op::Read)
                    } else if name.starts_with("global_atomic_") {
                        Some(Op::Atomic)
                    } else {
                        Some(Op::Write)
                    }
                }
                Fields::Smem { .. }
                    if name.starts_with("s_load_dword")
                        && scalar.get(&(b, i)).is_some_and(|a| a.param == MEMORY) =>
                {
                    Some(Op::Read)
                }
                _ => None,
            };
            if let Some(op) = op {
                ops[b].push((i, op));
            }
        }
    }
    ops
}

/// The fewest sites that order cross-half UAV writes before later reads in `p`. `conv[b]`:
/// every thread of the group reaches block `b`, so a group barrier there cannot hang.
fn uav_order(
    p: &Program,
    st: &Structured,
    native: &NativeProgram,
    res: &Resources,
    conv: &[bool],
    fence_only: &HashSet<usize>,
) -> UavOrder {
    let n = st.exits.len().min(p.blocks.len());
    if n == 0 {
        return UavOrder::default();
    }
    let ops = accesses(p, native, res, n, fence_only);
    let has = |want: Op| ops.iter().flatten().any(|&(_, op)| op == want);
    let (has_write, has_atomic, has_read) = (has(Op::Write), has(Op::Atomic), has(Op::Read));
    if (!has_write && !has_atomic) || (!has_read && !(has_write && has_atomic)) {
        return UavOrder::default();
    }

    let is_conv = |b: usize| conv.get(b).copied().unwrap_or(false);
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (b, e) in st.exits.iter().enumerate().take(n) {
        match *e {
            LaneExit::Jump(t) if t < n => succ[b].push(t),
            LaneExit::Branch {
                taken, not_taken, ..
            } => {
                succ[b].extend([taken, not_taken].into_iter().filter(|&t| t < n));
            }
            LaneExit::Indirect => {
                // (not followed: a fence before every read, and every atomic after a write)
                let fence_before_inst: HashSet<(usize, usize)> = ops
                    .iter()
                    .enumerate()
                    .flat_map(|(b, o)| o.iter().map(move |&(i, op)| (b, i, op)))
                    .filter(|&(_, _, op)| op == Op::Read || (op == Op::Atomic && has_write))
                    .map(|(b, i, _)| (b, i))
                    .collect();
                return UavOrder {
                    needed: !fence_before_inst.is_empty(),
                    fence_before_inst,
                    ..UavOrder::default()
                };
            }
            _ => {}
        }
    }

    // Blocks not every thread runs: whether a UAV read (or atomic) is reachable through such
    // blocks without passing a group-wide barrier or a block every thread runs.
    let mut div_reads_any = vec![false; n];
    let mut div_reads_atomic = vec![false; n];
    let mut passes_through = vec![false; n];
    for b in (0..n).filter(|&b| !is_conv(b)) {
        let mut hit_sync = false;
        for &(_, op) in &ops[b] {
            match op {
                Op::Sync => {
                    hit_sync = true;
                    break;
                }
                Op::Read => div_reads_any[b] = true,
                Op::Atomic => div_reads_atomic[b] = true,
                Op::Write => {}
            }
        }
        passes_through[b] = !hit_sync;
    }
    let mut changed = true;
    while changed {
        changed = false;
        for b in (0..n).rev() {
            if is_conv(b) || !passes_through[b] {
                continue;
            }
            let r = succ[b].iter().any(|&t| !is_conv(t) && div_reads_any[t]);
            let a = succ[b].iter().any(|&t| !is_conv(t) && div_reads_atomic[t]);
            if r && !div_reads_any[b] {
                div_reads_any[b] = true;
                changed = true;
            }
            if a && !div_reads_atomic[b] {
                div_reads_atomic[b] = true;
                changed = true;
            }
        }
    }

    let rpo: Vec<usize> = crate::ir::reverse_postorder(&p.blocks)
        .into_iter()
        .filter(|&b| b < n)
        .collect();
    let mut before_inst: HashSet<(usize, usize)> = HashSet::new();
    let mut before_exit = vec![false; n];
    // (what is pending at each block's start: a write, an atomic)
    let mut in_state: Vec<(bool, bool)>;
    loop {
        in_state = vec![(false, false); n];
        let mut df_changed = true;
        while df_changed {
            df_changed = false;
            for &b in &rpo {
                let (mut ds, mut da) = in_state[b];
                for &(i, op) in &ops[b] {
                    match op {
                        Op::Sync => (ds, da) = (false, false),
                        Op::Read if before_inst.contains(&(b, i)) => (ds, da) = (false, false),
                        Op::Read => {}
                        Op::Atomic => {
                            if before_inst.contains(&(b, i)) {
                                ds = false;
                            }
                            da = true;
                        }
                        Op::Write => ds = true,
                    }
                }
                if before_exit[b] {
                    (ds, da) = (false, false);
                }
                if ds || da {
                    for &t in &succ[b] {
                        let prev = in_state[t];
                        let next = (prev.0 || ds, prev.1 || da);
                        if next != prev {
                            in_state[t] = next;
                            df_changed = true;
                        }
                    }
                }
            }
        }

        let mut added = false;
        for &b in rpo.iter().filter(|&&b| is_conv(b)) {
            let (mut ds, mut da) = in_state[b];
            for &(i, op) in &ops[b] {
                match op {
                    Op::Sync => (ds, da) = (false, false),
                    Op::Read => {
                        if before_inst.contains(&(b, i)) {
                            (ds, da) = (false, false);
                        } else if ds || da {
                            before_inst.insert((b, i));
                            (ds, da) = (false, false);
                            added = true;
                        }
                    }
                    Op::Atomic => {
                        if before_inst.contains(&(b, i)) {
                            ds = false;
                        } else if ds {
                            before_inst.insert((b, i));
                            ds = false;
                            added = true;
                        }
                        da = true;
                    }
                    Op::Write => ds = true,
                }
            }
            if !before_exit[b]
                && (ds || da)
                && succ[b]
                    .iter()
                    .any(|&t| !is_conv(t) && (div_reads_any[t] || ds && div_reads_atomic[t]))
            {
                before_exit[b] = true;
                added = true;
            }
            if added {
                break;
            }
        }
        if !added {
            break;
        }
    }

    let mut fence_before_inst = HashSet::new();
    for &b in rpo.iter().filter(|&&b| !is_conv(b)) {
        let (mut ds, mut da) = in_state[b];
        for &(i, op) in &ops[b] {
            match op {
                Op::Sync => (ds, da) = (false, false),
                Op::Read => {
                    if ds || da {
                        fence_before_inst.insert((b, i));
                        (ds, da) = (false, false);
                    }
                }
                Op::Atomic => {
                    if ds {
                        fence_before_inst.insert((b, i));
                        ds = false;
                    }
                    da = true;
                }
                Op::Write => ds = true,
            }
        }
    }

    let needed =
        !before_inst.is_empty() || before_exit.iter().any(|&x| x) || !fence_before_inst.is_empty();
    UavOrder {
        needed,
        before_inst,
        before_exit,
        fence_before_inst,
    }
}

impl<'a> Lower<'a> {
    /// Before instruction `i` of block `b`: the group barrier with a UAV fence, or the fence
    /// alone, the plan asks for there.
    pub(super) fn uav_order_before(&mut self, b: usize, i: usize) {
        if self.uav.before_inst.contains(&(b, i)) {
            self.uav_sync();
        } else if self.uav.fence_before_inst.contains(&(b, i)) {
            self.memory_fence();
        }
    }

    /// Before the exit of block `b`: the group barrier with a UAV fence the plan asks for there.
    pub(super) fn uav_order_exit(&mut self, b: usize) {
        if self.uav.before_exit.get(b).copied().unwrap_or(false) {
            self.uav_sync();
        }
    }

    /// A group barrier with a UAV fence (`dx.op.barrier` mode `1 | 2`); the fence alone with
    /// `VICTORY_GROUP_SYNC=0`.
    fn uav_sync(&mut self) {
        let mode = if super::super::group_sync() == 0 {
            2
        } else {
            1 | 2
        };
        #[cfg(test)]
        if mode & 1 != 0 {
            self.meet.group_barriers += 1;
        }
        let (mode, void) = (self.s.m.i32(mode), self.s.t.void);
        self.s
            .op(self.cur, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
    }
}
