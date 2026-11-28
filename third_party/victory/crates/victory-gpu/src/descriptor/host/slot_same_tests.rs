use std::sync::{Arc, Weak};

use super::super::View;
use super::super::view_cache::tests::TitleBuffer;
use super::*;

#[test]
fn the_switch_is_live() {
    victory_core::settings::check_live("VICTORY_HEAP_SLOT_SAME", "1", || MODE.get(), 0, 1);
}

#[test]
fn a_last_look_stands_only_for_its_record_its_view_shown_and_its_tables() {
    let mut s: Slots<u8> = Slots::default();
    let r = [7, 8, 9];
    assert_eq!(s.check(3, r, true, 5), Found::Changed, "nothing kept");
    s.put(3, r, 5, 1, 16, [100, 200], true);
    assert_eq!(s.check(3, r, true, 5), Found::Stands);
    assert_eq!(s.answer(3), Some((&1, 16, 100, 200)));
    assert_eq!(
        s.check(3, [7, 8, 10], true, 5),
        Found::Changed,
        "another record"
    );
    assert_eq!(
        s.check(3, r, false, 5),
        Found::Changed,
        "the view is not shown"
    );
    assert_eq!(s.check(3, r, true, 6), Found::Same, "the tables changed");
    s.put(3, r, 5, 1, 16, [100, 200], false);
    assert_eq!(
        s.check(3, r, true, 5),
        Found::Same,
        "not reusable: own bytes or made"
    );
    s.clear(3);
    assert_eq!(s.check(3, r, true, 5), Found::Changed, "let go");
    assert_eq!(s.check(1 << 20, r, true, 5), Found::Changed, "past the end");
}

/// A raw placed view of `[address + first * 4, + count * 4)` of a title buffer.
fn part_view(title: &TitleBuffer, first: u64, count: u32) -> View {
    let (view, _) = title.view();
    let View::Placed(unordered, resource, mut desc) = view else {
        unreachable!()
    };
    (desc[4], desc[5]) = (first as u32, (first >> 32) as u32);
    desc[6] = count;
    View::Placed(unordered, resource, desc)
}

type Answer = Option<((Arc<Shadow>, u64, u64), bool)>;

fn same_answer(a: &Answer, b: &Answer) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(((x, xf, xl), xo)), Some(((y, yf, yl), yo))) => {
            Arc::ptr_eq(x, y) && xf == yf && xl == yl && xo == yo
        }
        _ => false,
    }
}

/// Passes over views of title buffers, with the title releasing and making
/// buffers again between some of them (which changes the copy tables): every
/// answer a kept look gives is the one `buffer_copy` gives at that moment.
#[test]
fn a_kept_answer_is_the_lookup_s_answer_whenever_it_stands() {
    const TITLES: usize = 12;
    const SLOTS: u32 = 96;
    let mut titles: Vec<TitleBuffer> = (0..TITLES)
        .map(|i| TitleBuffer::new(0x5107_5a00 + i))
        .collect();
    let probe = part_view(&titles[0], 0, 64);
    if super::super::buffer_copy_own(&probe).is_none() {
        return; // no host GPU here
    }
    // Per slot: a title and a part of it; records are the slots' own.
    let view_of = |titles: &[TitleBuffer], slot: u32| {
        let t = &titles[slot as usize % TITLES];
        let first = u64::from(slot / TITLES as u32) * 64;
        part_view(t, first, 64 + slot % 7 * 16)
    };
    let mut slots: Slots<Weak<Shadow>> = Slots::default();
    let mut rng = 0x5107_5a3e_feed_0088u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let (mut stood, mut passes) = (0usize, 0usize);
    let mut owner = 0x5107_6000usize;
    while passes < 400 && !(passes >= 60 && stood > 0) {
        passes += 1;
        // Between passes: now and then the title makes a buffer again.
        if next() % 3 == 0 {
            owner += 1;
            let i = next() as usize % TITLES;
            titles[i].made_again(owner);
        }
        let epoch = crate::shadow::view_epoch();
        for slot in 0..SLOTS {
            if next() % 2 == 0 {
                continue; // not due this pass
            }
            let view = view_of(&titles, slot);
            let record = [1, slot, 1];
            let found = slots.check(slot, record, true, epoch);
            let fresh: Answer = super::super::buffer_copy_own(&view);
            if found == Found::Stands {
                let (copy, _, from, to) = slots.answer(slot).unwrap();
                let kept: Answer = copy.upgrade().map(|c| ((c, from, to - from), false));
                if kept.is_some() {
                    assert!(
                        same_answer(&kept, &fresh),
                        "pass {passes} slot {slot}: the kept answer differs from the lookup's"
                    );
                    stood += 1;
                }
            }
            match &fresh {
                Some(((copy, from, len), own)) => {
                    let stride = 0;
                    slots.put(
                        slot,
                        record,
                        epoch,
                        Arc::downgrade(copy),
                        stride,
                        [*from, from + len],
                        !own,
                    )
                }
                None => slots.clear(slot),
            }
        }
    }
    println!("kept answers that stood: {stood} in {passes} passes");
    assert!(
        stood > 0,
        "no kept answer stood in {passes} passes (other tests change the tables?)"
    );
}

/// (#88) Release microbench, on the host GPU (take the `gpu` lock): per due
/// slot, `buffer_copy` (the old pass's lookup after the view is found shown)
/// against a kept answer (check, upgrade, mark in use), over 2,500 due slots a
/// frame on 512 title buffers; with the tables quiet, and with one buffer made
/// again every frame (every kept answer then falls back: its cost on top).
/// Run: `cargo test --release -p victory-gpu --lib bench_slot_same -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_slot_same() {
    const TITLES: usize = 512;
    const DUE: u32 = 2500;
    const FRAMES: usize = 200;
    let mut titles: Vec<TitleBuffer> = (0..TITLES)
        .map(|i| TitleBuffer::new(0x5107_b000 + i))
        .collect();
    let views: Vec<View> = (0..DUE)
        .map(|slot| {
            let t = &titles[slot as usize % TITLES];
            let first = u64::from(slot / TITLES as u32) * 256;
            if slot % 3 == 0 {
                t.view().0
            } else {
                part_view(t, first, 128 + slot % 5 * 32)
            }
        })
        .collect();
    if super::super::buffer_copy_own(&views[0]).is_none() {
        println!("no host GPU");
        return;
    }
    let mut owner = 0x5107_c000usize;
    for churn in [false, true, false, true] {
        let mut slots: Slots<Weak<Shadow>> = Slots::default();
        let (mut old_ns, mut new_ns, mut reused) = (0u128, 0u128, 0usize);
        for frame in 0..FRAMES {
            if churn {
                owner += 1;
                titles[frame % TITLES].made_again(owner);
            }
            let epoch = crate::shadow::view_epoch();
            // The old way: a lookup per due slot.
            let old = |old_ns: &mut u128| {
                let t = std::time::Instant::now();
                for view in &views {
                    std::hint::black_box(super::super::buffer_copy_own(view));
                }
                *old_ns += t.elapsed().as_nanos();
            };
            // The new way: a kept answer where it stands, else the lookup, kept.
            let new = |new_ns: &mut u128, reused: &mut usize, slots: &mut Slots<Weak<Shadow>>| {
                let t = std::time::Instant::now();
                for (slot, view) in views.iter().enumerate() {
                    let slot = slot as u32;
                    let record = [1, slot, 1];
                    if slots.check(slot, record, true, epoch) == Found::Stands
                        && let Some((copy, stride, from, to)) = slots.answer(slot)
                        && let Some(copy) = copy.upgrade()
                    {
                        copy.touch();
                        std::hint::black_box((copy, stride, from, to));
                        *reused += 1;
                        continue;
                    }
                    if let Some(((copy, from, len), own)) = super::super::buffer_copy_own(view) {
                        slots.put(slot, record, epoch, Arc::downgrade(&copy), 0, [from, from + len], !own);
                    }
                }
                *new_ns += t.elapsed().as_nanos();
            };
            // Each first after a table change in turn, so neither gets the other's warm lookup.
            if frame % 2 == 0 {
                old(&mut old_ns);
                new(&mut new_ns, &mut reused, &mut slots);
            } else {
                new(&mut new_ns, &mut reused, &mut slots);
                old(&mut old_ns);
            }
        }
        let per = |ns: u128| ns as f64 / (FRAMES as f64 * f64::from(DUE));
        let ms = |ns: u128| ns as f64 / 1e6 / FRAMES as f64;
        println!(
            "slot_same churn={churn:5}: old {:.0} ns/slot ({:.3} ms/frame), new {:.0} ns/slot ({:.3} ms/frame), \
             reused {:.1}%",
            per(old_ns),
            ms(old_ns),
            per(new_ns),
            ms(new_ns),
            reused as f64 * 100.0 / (FRAMES as f64 * f64::from(DUE)),
        );
    }
}
