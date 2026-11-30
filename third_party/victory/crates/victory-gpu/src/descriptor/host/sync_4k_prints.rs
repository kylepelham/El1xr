//! (watchcut, #448) For the `VICTORY_HEAP_SYNC_4K` tests (`crate::descriptor::sync_4k`): the
//! compare `HostHeap::mirror_copied_page` makes of a record with its print.

#[cfg(test)]
use super::{record_is_zero, record_print};

/// The print `HostHeap::mirror_copied_page` keeps of a record it compared (tests).
#[cfg(test)]
pub(crate) fn print_of(record: &[u8]) -> u64 {
    record_print(record) | 1
}

/// Whether `HostHeap::mirror_copied_page` takes a record with print `last` for new (tests).
#[cfg(test)]
pub(crate) fn is_new(last: u64, record: &[u8]) -> bool {
    !(last == 0 && record_is_zero(record)) && print_of(record) != last
}
