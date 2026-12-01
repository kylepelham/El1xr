//! `VICTORY_HOT_SWITCHES=1` (read at start, off by default): the switches of [`HOT`] change
//! while the title runs, as Live settings do (`dev.py ask --set`, the menu, a schedule). Off,
//! they stay Restart: a change waits for the next start, as before.
//!
//! Each of them was read once into a static and is now read through a [`super::Live`] cell (one
//! atomic load while nothing changed; idea after trustno1-coder/VIctory-NVIDIA #2653's
//! `VICTORY_HOT_AB`, where every switch follows a file through a generation counter). Only
//! switches whose every use is a decision of its own call are listed: none sizes a resource,
//! starts a thread or needs bookkeeping gathered while it was on (the audit is in
//! `AnyXboxX-coord/hotswap/ready.md`). Unchanged, a cell reads what the static read.

use std::cell::Cell;
use std::sync::OnceLock;

/// The master switch.
pub const NAME: &str = "VICTORY_HOT_SWITCHES";

/// The switches made live by [`NAME`], sorted.
pub const HOT: &[&str] = &[
    "VICTORY_ALIAS_AFTER_UPLOAD",
    "VICTORY_ALIAS_DIRECT",
    "VICTORY_ALIAS_PINS",
    "VICTORY_AMBIENT_DEPTH_CHECK",
    "VICTORY_BARRIER_DEDUP",
    "VICTORY_BARRIER_GROUP_SKIP",
    "VICTORY_BUDGET_END_NO_WAIT",
    "VICTORY_BVH_REFRESH_ONCE",
    "VICTORY_CARD_COPIES",
    "VICTORY_FENCE_TIMELINE",
    "VICTORY_FORMAT_CAST",
    "VICTORY_INDIRECT_RAW",
    "VICTORY_JOINED_APART",
    "VICTORY_KEEP_OTHER_VIEWS",
    "VICTORY_LATE_WAIT_LISTS",
    "VICTORY_LIST_VIEWS",
    "VICTORY_LOOKUP_SPAN",
    "VICTORY_MERGE_SUBMISSIONS",
    "VICTORY_PARALLEL_REFRESH",
    "VICTORY_PREFILL_RETRY",
    "VICTORY_PRELUDE_RECHECK",
    "VICTORY_RIPE_BLOCKS",
    "VICTORY_RUN_SPLIT",
    "VICTORY_SETTLE_ROOM",
    "VICTORY_SKIN_LAYERS",
    "VICTORY_SPLIT_RAW",
    "VICTORY_SRGB_CAST",
    "VICTORY_SYNC_SHADOW",
    "VICTORY_TYPELESS_VIEW_DESC",
    "VICTORY_TYPELESS_WHOLE_VIEW",
    "VICTORY_VIEWS_REMADE_QUIET",
    "VICTORY_WIDE_REFRESH",
];

thread_local! {
    static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Whether [`NAME`] is `1`.
pub fn on() -> bool {
    if let Some(forced) = FORCED.with(Cell::get) {
        return forced;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(NAME).is_some_and(|v| v == "1"))
}

/// Whether `name` is one of [`HOT`].
pub fn listed(name: &str) -> bool {
    HOT.binary_search(&name).is_ok()
}

/// For tests: [`on`] as `forced` on this thread (`None`: the environment again).
#[doc(hidden)]
pub fn force(forced: Option<bool>) {
    FORCED.with(|f| f.set(forced));
}
