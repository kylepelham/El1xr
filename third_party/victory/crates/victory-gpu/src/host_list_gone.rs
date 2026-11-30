//! (auditfix #506) What goes with a host command list when it is dropped: its card budget
//! slot (`VICTORY_BUDGET_SLOT_REUSE`) and its GPU cost stamps (`VICTORY_GPU_COST`).

impl Drop for crate::host::HostList {
    fn drop(&mut self) {
        crate::indirect::card_budget::list_gone(self);
        #[cfg(windows)]
        crate::gpucost::forget(&self.list);
    }
}
