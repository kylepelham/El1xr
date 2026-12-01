//! (tablereuse, #434) `VICTORY_VIEW_CACHE_FAST=1` (Live, off by default): a texture view's hit in
//! the global view cache (`view_cache::copy_texture_memo`, the path of every record new to a
//! recording thread's memo: 10-30k a frame) without the texture's lock.
//!
//! Each such hit took the texture's `made` lock twice (`resource::host_copy`, then
//! `resource::first_shown` through `host_tiled`), cloning and dropping the host copy's `Arc` each
//! time: on a texture every recording thread reads, those lines move between cores
//! (`contention_bench`: `resource::host_side` 46 ns alone, 825 ns at 8 threads). With the switch
//! the host copy comes from the recording thread's generation-checked cache
//! (`resource::host_side_fast`, emptied at each list's start; `made_gen` changes with every change
//! of the texture's host side, under its lock) and the first shown level from that same copy.
//! The descriptor made and the cache entry it is checked against are unchanged.

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_VIEW_CACHE_FAST");

/// Whether view cache hits read the host copy from the thread's cache (`VICTORY_VIEW_CACHE_FAST`).
#[inline]
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    ON.get_bool()
}

#[cfg(test)]
thread_local! {
    /// The switch as this test thread sets it.
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// This test thread's switch (None: the setting).
#[cfg(test)]
pub(crate) fn force_for_test(on: Option<bool>) {
    FORCED.set(on);
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_switch_is_live_and_off_by_default() {
        victory_core::settings::check_live("VICTORY_VIEW_CACHE_FAST", "1", super::on, false, true);
    }
}
