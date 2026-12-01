//! (quickresume #533, P1a) With `VICTORY_QUICKRESUME_DOORS=1`, the function tables of the
//! objects we hand the title (graphics objects, runtime API objects, DirectStorage and
//! GameInput objects) go behind doors too: the first time a table is handed out, each of its
//! entries is replaced in place by the door to that function ([`crate::doors`]). The object and
//! its table stay where they are, so the title's pointers and our own table comparisons
//! (`list::is_list`, `root.rs`, `queue.rs`) are unchanged; a reload repoints the doors.
//!
//! A table's length is not known where it is handed out: its entries are taken while they point
//! into an executable section of our image (at most [`MOST`]). Running past a table's end into
//! a neighbouring table of functions only puts those behind doors early, which calls cannot
//! tell apart.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

/// Entries one table may have, at most.
const MOST: usize = 256;
/// `IMAGE_SCN_MEM_EXECUTE`.
const EXECUTE: u32 = 0x2000_0000;

static DONE: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());
static TABLES: AtomicUsize = AtomicUsize::new(0);
static ENTRIES: AtomicUsize = AtomicUsize::new(0);

/// Called by `victory_core::quickresume::table_handed_out` once the doors are on.
pub fn install() {
    if crate::doors::on() {
        victory_core::quickresume::set_table_hook(door_table);
    }
}

/// Tables behind doors so far, and their entries.
pub fn counts() -> (usize, usize) {
    (
        TABLES.load(Ordering::Relaxed),
        ENTRIES.load(Ordering::Relaxed),
    )
}

fn door_table(table: usize) {
    let n = door_table_in(table, code());
    if n != 0 {
        let (tables, entries) = counts();
        println!(
            "quickresume doors: table {tables} at {} behind doors ({n} entries; {entries} in all, \
             {} doors)",
            crate::crash::locate(table),
            crate::doors::count()
        );
    }
}

/// Puts the table at `table` behind doors once; its entries are those pointing into `code`.
/// Returns how many entries it changed.
pub(crate) fn door_table_in(table: usize, code: &[(usize, usize)]) -> usize {
    if table == 0 || table % 8 != 0 {
        return 0;
    }
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if !done.insert(table) {
        return 0;
    }
    let entries = table as *mut usize;
    let inside = |f: usize| code.iter().any(|&(lo, hi)| (lo..hi).contains(&f));
    let mut doors = Vec::new();
    while doors.len() < MOST {
        // SAFETY: a table of ours, read up to its first entry that is not a function of ours.
        let entry = unsafe { entries.add(doors.len()).read_volatile() };
        if !inside(entry) {
            break;
        }
        doors.push(crate::doors::make(entry).unwrap_or(entry));
    }
    if doors.is_empty() {
        return 0;
    }
    let len = doors.len() * 8;
    let mut old = 0;
    // SAFETY: the table's own entries in our image, made writable while written; other threads
    // read either the function or its door, which lead to the same place.
    unsafe {
        if VirtualProtect(entries.cast(), len, PAGE_READWRITE, &mut old) == 0 {
            return 0;
        }
        for (i, &door) in doors.iter().enumerate() {
            entries.add(i).write_volatile(door);
        }
        VirtualProtect(entries.cast(), len, old, &mut old);
    }
    TABLES.fetch_add(1, Ordering::Relaxed);
    ENTRIES.fetch_add(doors.len(), Ordering::Relaxed);
    doors.len()
}

/// The executable sections of our image.
fn code() -> &'static [(usize, usize)] {
    static CODE: OnceLock<Vec<(usize, usize)>> = OnceLock::new();
    CODE.get_or_init(|| {
        crate::quickresume_probe::module_range(door_table as *const () as usize)
            .map(|(base, _)| executable_sections(base))
            .unwrap_or_default()
    })
}

/// The executable sections of the image mapped at `base`, as `(start, end)`.
pub(crate) fn executable_sections(base: usize) -> Vec<(usize, usize)> {
    // SAFETY: a mapped image's headers: `e_lfanew` at 0x3c; in the NT headers the section count
    // at +6, the optional header's size at +20, the section table after it, 40 bytes each with
    // the virtual size at +8, the address at +12 and the characteristics at +36.
    unsafe {
        let read32 = |at: usize| (at as *const u32).read_unaligned();
        let read16 = |at: usize| (at as *const u16).read_unaligned();
        let nt = base + read32(base + 0x3c) as usize;
        let count = read16(nt + 6) as usize;
        let first = nt + 24 + read16(nt + 20) as usize;
        (0..count)
            .map(|i| first + i * 40)
            .filter(|&s| read32(s + 36) & EXECUTE != 0)
            .map(|s| {
                let start = base + read32(s + 12) as usize;
                (start, start + read32(s + 8) as usize)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn one() -> u32 {
        1
    }
    extern "system" fn two() -> u32 {
        2
    }

    #[repr(C, align(8))]
    struct Table([usize; 3]);

    #[test]
    fn a_table_is_put_behind_doors_up_to_its_end_and_still_calls_the_same_functions() {
        static mut TABLE: Table = Table([0; 3]);
        let table = (&raw mut TABLE).cast::<usize>();
        let (f1, f2) = (one as *const () as usize, two as *const () as usize);
        // SAFETY: a table of this test only.
        unsafe {
            table.write(f1);
            table.add(1).write(f2);
            table.add(2).write(0);
        }
        let code = [(f1.min(f2), f1.max(f2) + 1)];
        assert_eq!(door_table_in(table as usize, &code), 2);
        assert_eq!(door_table_in(table as usize, &code), 0, "once");
        // SAFETY: as above; each entry is now a door to a `fn() -> u32`.
        unsafe {
            let (d1, d2) = (table.read_volatile(), table.add(1).read_volatile());
            assert_ne!(d1, f1);
            assert_eq!(crate::doors::target(d1), Some(f1));
            assert_eq!(
                std::mem::transmute::<usize, extern "system" fn() -> u32>(d1)(),
                1
            );
            assert_eq!(
                std::mem::transmute::<usize, extern "system" fn() -> u32>(d2)(),
                2
            );
            assert_eq!(table.add(2).read_volatile(), 0);
        }
    }

    #[test]
    fn this_image_has_code() {
        let code = code();
        assert!(!code.is_empty());
        let f = one as *const () as usize;
        assert!(code.iter().any(|&(lo, hi)| (lo..hi).contains(&f)));
    }
}
