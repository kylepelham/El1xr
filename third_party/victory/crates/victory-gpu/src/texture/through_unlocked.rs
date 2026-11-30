//! (hitchfree, audit 2026-11-30 #16) `VICTORY_THROUGH_UNLOCKED=1`, Live, off unless set: the copy
//! buffer of an alias view (`texture::alias`) is made with the table of copy buffers (`THROUGH`)
//! unlocked. Every alias copy of every recording thread looks in that table, and making a buffer is
//! a `CreateCommittedResource` of up to the texture's size: all of them waited behind it. The
//! table is looked at under the lock, the buffer made outside it, and put in under the lock again;
//! one another thread put in meanwhile wins, and ours is dropped (no list has named it yet).

use std::collections::HashMap;
use std::sync::Arc;

static ON: victory_core::settings::Live = victory_core::settings::Live::flag("VICTORY_THROUGH_UNLOCKED");

pub(super) fn on() -> bool {
    ON.get_bool()
}

/// Puts `made` in `map` for `placed` unless an entry is there already: the entry the table keeps.
pub(super) fn keep<T>(map: &mut HashMap<usize, Arc<T>>, placed: usize, made: Arc<T>) -> Arc<T> {
    map.entry(placed).or_insert(made).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_live() {
        victory_core::settings::check_live("VICTORY_THROUGH_UNLOCKED", "1", on, false, true);
    }

    #[test]
    fn the_first_buffer_put_in_wins() {
        let mut map = HashMap::new();
        let first = keep(&mut map, 7, Arc::new(1));
        let second = keep(&mut map, 7, Arc::new(2));
        assert_eq!((*first, *second), (1, 1));
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(*keep(&mut map, 8, Arc::new(3)), 3);
        assert_eq!(map.len(), 2);
    }
}
