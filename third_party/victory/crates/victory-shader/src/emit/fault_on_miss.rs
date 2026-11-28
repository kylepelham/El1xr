//! (`VICTORY_MEMORY_FAULT_ON_MISS=1`) The fault note of a raw-address access
//! (`shader::SLOT_FAULTS`) is stored only by lanes whose page has no copy.
//! Without the switch every lane of every `global_*` / `s_load` through
//! `shader::SLOT_MEMORY` stores, a mapped page to the sink dword `faults[0]`:
//! the faults buffer is a host-visible upload buffer, so each store is a
//! write across the bus, and all lanes of all waves store to the same dword.
//! With the switch the store sits behind a branch on the miss, so mapped
//! pages store nothing; the dwords the host reads back are the same (the
//! sink is never read). Part of the shader cache key (a `VICTORY_*` name in
//! this crate).

use super::{Attr, Lower, V};

#[cfg(test)]
thread_local! {
    /// Tests: the switch for this thread.
    pub(in crate::emit) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether only missing pages store their fault note (`VICTORY_MEMORY_FAULT_ON_MISS=1`).
pub fn on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MEMORY_FAULT_ON_MISS").is_some_and(|v| v == "1"))
}

impl Lower<'_> {
    /// Stores `page` at `place` (a byte offset past the sink) of the faults
    /// buffer, only in lanes where `missing` holds.
    pub(super) fn fault_store_on_miss(&mut self, missing: V, place: V, page: V) {
        use super::super::shader::SLOT_FAULTS;
        let at = self.begin_guarded(Some(missing));
        let c = self.cur;
        let faults = self.s.root_uav_handle(SLOT_FAULTS);
        let (iu, void) = (self.s.m.undef(self.s.t.i32), self.s.t.void);
        let (mask, align) = (self.s.m.i8(1), self.s.m.i32(4));
        self.s.op(
            c,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            void,
            140,
            &[faults, place, iu, page, iu, iu, iu, mask, align],
        );
        self.end_guarded(at, &[]);
    }
}
