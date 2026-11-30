use super::*;

/// A title heap of `n` records in memory, read as the mirror reads them.
struct Heap(Vec<Record>);

impl Heap {
    fn read(&self) -> impl Fn(u32) -> Option<Record> + '_ {
        |slot| self.0.get(slot as usize).copied()
    }
}

fn rec(k: u64) -> Record {
    [crate::descriptor::VIEW_TAG, k as u32, 7]
}

const HOST: u32 = 8;
const NULL: u32 = 99;

/// Low slots 0..8 hold records 10..18; slots 8..16 (the ring) zero.
fn setup() -> (Heap, Core) {
    let mut heap = Heap(vec![[0; 3]; 16]);
    let core = Core::new(HOST, NULL, 16, None);
    for i in 0..HOST {
        heap.0[i as usize] = rec(10 + u64::from(i));
        assert_eq!(core.note(i, &heap.0[i as usize], &heap.read()), Note::Low);
    }
    (heap, core)
}

#[test]
fn a_ring_copy_of_a_low_record_reads_the_low_slot_with_the_same_bytes() {
    let (mut heap, core) = setup();
    assert_eq!(core.entry(3), 3, "low slots are their own");
    assert_eq!(core.entry(9), NULL, "ring slots start null");
    heap.0[9] = heap.0[5];
    assert_eq!(core.note(9, &heap.0[9], &heap.read()), Note::Matched);
    assert_eq!(core.entry(9), 5);
    assert_eq!(
        heap.0[core.entry(9) as usize],
        heap.0[9],
        "same descriptor bytes"
    );
    assert_eq!(core.note(9, &heap.0[9], &heap.read()), Note::Unchanged);
    // a record no low slot holds, and a zero one
    heap.0[10] = rec(77);
    assert_eq!(core.note(10, &heap.0[10], &heap.read()), Note::Unmatched);
    assert_eq!(core.entry(10), NULL);
    assert_eq!(core.note(11, &[0; 3], &heap.read()), Note::Zero);
    assert_eq!(core.bind_slot(10, &heap.0[10], &heap.read()), None);
}

#[test]
fn a_ring_slot_follows_the_titles_rewrite_and_never_keeps_the_old_low_slot() {
    let (mut heap, core) = setup();
    heap.0[12] = heap.0[2];
    core.note(12, &heap.0[12], &heap.read());
    assert_eq!(core.bind_slot(12, &heap.0[12], &heap.read()), Some(2));
    // the title reuses ring slot 12 for another record: found at the bind before heap-sync
    heap.0[12] = heap.0[6];
    assert_eq!(core.bind_slot(12, &heap.0[12], &heap.read()), Some(6));
    assert_eq!(core.entry(12), 6);
    assert_eq!(core.note(12, &heap.0[12], &heap.read()), Note::Unchanged);
}

#[test]
fn a_rewritten_low_slot_is_not_read_through_a_ring_slot_that_named_it() {
    let (mut heap, core) = setup();
    heap.0[13] = heap.0[4];
    core.note(13, &heap.0[13], &heap.read());
    assert_eq!(core.entry(13), 4);
    // the title makes another view in low slot 4; ring slot 13 still holds the old record
    heap.0[4] = rec(500);
    assert_eq!(core.note(4, &heap.0[4], &heap.read()), Note::Low);
    assert_eq!(
        core.bind_slot(13, &heap.0[13], &heap.read()),
        None,
        "no low slot holds it now"
    );
    assert_eq!(core.entry(13), NULL);
    // the new record is found at its slot
    heap.0[14] = heap.0[4];
    assert_eq!(core.note(14, &heap.0[14], &heap.read()), Note::Matched);
    assert_eq!(core.entry(14), 4);
}

#[test]
fn a_hash_match_with_other_bytes_is_not_taken() {
    let (mut heap, core) = setup();
    heap.0[9] = heap.0[1];
    // the low slot's bytes change under the index without heap-sync seeing it yet
    heap.0[1] = rec(900);
    assert_eq!(core.note(9, &heap.0[9], &heap.read()), Note::Unmatched);
}

#[test]
fn the_mapped_table_gets_every_change_and_starts_as_identity() {
    let mut out = vec![0u32; 16];
    let core = Core::new(HOST, NULL, 16, Some(out.as_mut_ptr()));
    let mut heap = Heap(vec![[0; 3]; 16]);
    heap.0[0] = rec(1);
    core.note(0, &heap.0[0], &heap.read());
    heap.0[15] = rec(1);
    core.note(15, &heap.0[15], &heap.read());
    drop(core);
    assert_eq!(&out[..8], &[0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(&out[8..15], &[NULL; 7]);
    assert_eq!(out[15], 0);
}

#[test]
fn a_ring_slot_heap_sync_never_noted_is_found_at_its_first_bind() {
    // (=2) heap-sync notes low slots only; the ring is looked up when a bind reads it.
    let (mut heap, core) = setup();
    heap.0[11] = heap.0[7];
    assert_eq!(core.entry(11), NULL);
    assert_eq!(core.bind_slot(11, &heap.0[11], &heap.read()), Some(7));
    assert_eq!(core.entry(11), 7);
    assert_eq!(heap.0[core.entry(11) as usize], heap.0[11]);
}

#[test]
fn one_view_in_two_low_slots_survives_the_rewrite_of_either() {
    let (mut heap, core) = setup();
    // low slot 6 takes the view of low slot 2 as well
    heap.0[6] = heap.0[2];
    core.note(6, &heap.0[6], &heap.read());
    // then the title rewrites slot 2 (the first the index saw)
    heap.0[2] = rec(600);
    core.note(2, &heap.0[2], &heap.read());
    heap.0[9] = heap.0[6];
    assert_eq!(core.note(9, &heap.0[9], &heap.read()), Note::Matched);
    assert_eq!(core.entry(9), 6);
    // and slot 6 too: no slot holds it now
    heap.0[6] = rec(601);
    core.note(6, &heap.0[6], &heap.read());
    assert_eq!(core.bind_slot(9, &heap.0[9], &heap.read()), None);
}

#[test]
fn a_record_naming_no_view_is_never_matched() {
    let (mut heap, core) = setup();
    heap.0[3] = [0x1234_5678, 3, 7];
    assert_eq!(core.note(3, &heap.0[3], &heap.read()), Note::Low);
    heap.0[10] = heap.0[3];
    assert_eq!(core.note(10, &heap.0[10], &heap.read()), Note::Zero);
    assert_eq!(core.entry(10), NULL);
}
