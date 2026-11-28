//! (feedcard, #88) Release microbench of the heap-buffers pass's per-slot steps, on the host
//! GPU, with the real functions the pass calls for a due slot (`draw::State::heap_buffers`).
//! Run: `cargo test --release -p victory-gpu --lib bench_heap_slot_steps -- --ignored --nocapture`

use std::sync::Arc;
use std::time::Instant;

use super::super::View;
use super::view_cache::tests::TitleBuffer;
use super::{HostHeap, buffer_copy_own, view_stride};

const SLOTS: u32 = 13_000;
const TITLES: usize = 512;

/// Title slots (32 bytes each), as a heap's records are.
struct Records(Vec<[u32; 8]>);

impl Records {
    fn handle(&self, index: u32) -> u64 {
        self.0[index as usize].as_ptr() as u64
    }
}

/// A placed raw SRV of `count` dwords from dword `first` of `title`.
fn write_view(records: &Records, index: u32, title: &TitleBuffer, first: u32, count: u32) {
    let (view, _) = title.view();
    let View::Placed(_, resource, mut desc) = view else {
        unreachable!()
    };
    (desc[4], desc[5], desc[6]) = (first, 0, count);
    crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &desc, records.handle(index));
}

#[test]
#[ignore = "timing; run alone, on the host GPU"]
fn bench_heap_slot_steps() {
    let Some(heap) = HostHeap::new(false, SLOTS + 64) else {
        println!("no host GPU");
        return;
    };
    let titles: Vec<TitleBuffer> = (0..TITLES)
        .map(|i| TitleBuffer::new(0x5107_d000 + i))
        .collect();
    let records = Records(vec![[0u32; 8]; SLOTS as usize]);
    let layout = |index: u32, round: u32| {
        let t = index as usize % TITLES;
        let first = (index / TITLES as u32 * 64 + round * 16) % 8192;
        (t, first, 64 + index % 5 * 32)
    };
    for index in 0..SLOTS {
        let (t, first, count) = layout(index, 0);
        write_view(&records, index, &titles[t], first, count);
    }
    // Host copies first, as `VICTORY_BUFFER_AHEAD` makes them before the pass.
    for title in &titles {
        drop(crate::shadow::find(title.address(), 1 << 16));
    }
    let mut picked: crate::heap_pass::Picked<Arc<crate::shadow::Shadow>> =
        crate::heap_pass::Picked::new(false);

    println!(
        "HEAP_SLOT_STEPS,pass,record ns,mirror ns,buffer_copy ns,keep ns,range write ns,total ns,made"
    );
    // Passes: 0 fresh records (made), 1-2 the same records (shown), 3 records rewritten to other
    // views (made again), 4 the same again (shown).
    for pass in 0..5u32 {
        if pass == 3 {
            for index in 0..SLOTS {
                let (t, first, count) = layout(index, 1);
                write_view(&records, index, &titles[t], first, count);
            }
        }
        let mut ns = [0u128; 5];
        let mut made = 0u32;
        let t_all = Instant::now();
        for index in 0..SLOTS {
            let handle = records.handle(index);
            let t = Instant::now();
            let record = crate::descriptor::record_at(handle);
            let entry = crate::descriptor::record_entry(record);
            ns[0] += t.elapsed().as_nanos();

            let t = Instant::now();
            let Some((view, resolved)) = heap.mirror_heap_buffer(index, handle) else {
                continue;
            };
            ns[1] += t.elapsed().as_nanos();
            made += u32::from(resolved.is_some());

            let t = Instant::now();
            let stride = view_stride(&view).unwrap_or(0);
            let found = match resolved {
                Some(copy) => Some((copy, false)),
                None => buffer_copy_own(&view),
            };
            ns[2] += t.elapsed().as_nanos();
            let Some(((copy, from, len), _)) = found else {
                continue;
            };

            let t = Instant::now();
            let key = Arc::as_ptr(&copy) as usize;
            picked.keep(index, key, &copy, [from, from + len], record, entry);
            ns[3] += t.elapsed().as_nanos();

            let t = Instant::now();
            heap.write_buffer_range_shadow(index, &copy, from, len, stride);
            ns[4] += t.elapsed().as_nanos();
        }
        let total = t_all.elapsed().as_nanos();
        let per = |n: u128| n as f64 / f64::from(SLOTS);
        println!(
            "HEAP_SLOT_STEPS,{pass},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{made}",
            per(ns[0]),
            per(ns[1]),
            per(ns[2]),
            per(ns[3]),
            per(ns[4]),
            per(total),
        );
    }

    // The make's own steps, records rewritten again: what `mirror_with_made` does for a slot
    // whose record changed, step by step (its `made` lock left out).
    println!("HEAP_SLOT_MAKE,note_buffer_into ns,copy lookup ns,make ns (lookup + create),keep ns");
    for round in [2u32, 3] {
        let mut views = Vec::with_capacity(SLOTS as usize);
        for index in 0..SLOTS {
            let (t, first, count) = layout(index, round);
            write_view(&records, index, &titles[t], first, count);
            let handle = records.handle(index);
            let [_, i, generation] = crate::descriptor::record_at(handle);
            views.push(super::super::view_at(i, generation).expect("a placed view"));
        }
        let mut ns = [0u128; 4];
        for (index, view) in (0..SLOTS).zip(&views) {
            let t = Instant::now();
            std::hint::black_box(heap.note_buffer_into(index, Some(view), false, false, None));
            ns[0] += t.elapsed().as_nanos();
            let t = Instant::now();
            if let Some((address, len, desc, buffer_view)) = super::buffer_srv_args(view) {
                std::hint::black_box(super::buffer_srv_copies(address, len, &desc, buffer_view));
            }
            ns[1] += t.elapsed().as_nanos();
            let t = Instant::now();
            let made = super::make(view, heap.cpu(index));
            ns[2] += t.elapsed().as_nanos();
            let t = Instant::now();
            if let Some((kept, _)) = made {
                heap.keep(index, kept);
            }
            ns[3] += t.elapsed().as_nanos();
        }
        let per = |n: u128| n as f64 / f64::from(SLOTS);
        println!(
            "HEAP_SLOT_MAKE,{:.0},{:.0},{:.0},{:.0}",
            per(ns[0]),
            per(ns[1]),
            per(ns[2]),
            per(ns[3])
        );
    }

    // `Picked::keep` interleaved with the makes (as the pass does) against all of a pass's keeps
    // applied after its makes, in the same order.
    println!("HEAP_SLOT_KEEP,round,interleaved keep ns,batched keep ns,mirror ns interleaved,mirror ns batched");
    for round in [4u32, 5, 6, 7] {
        let mut res = [0f64; 4];
        for (k, batched) in [false, true].into_iter().enumerate() {
            let r = round * 2 + k as u32;
            for index in 0..SLOTS {
                let (t, first, count) = layout(index, r);
                write_view(&records, index, &titles[t], first, count);
            }
            let mut ops = Vec::with_capacity(SLOTS as usize);
            let (mut keep_ns, mut mirror_ns) = (0u128, 0u128);
            for index in 0..SLOTS {
                let handle = records.handle(index);
                let record = crate::descriptor::record_at(handle);
                let entry = crate::descriptor::record_entry(record);
                let t = Instant::now();
                let Some((view, resolved)) = heap.mirror_heap_buffer(index, handle) else {
                    continue;
                };
                mirror_ns += t.elapsed().as_nanos();
                let found = match resolved {
                    Some(copy) => Some(copy),
                    None => buffer_copy_own(&view).map(|(c, _)| c),
                };
                let Some((copy, from, len)) = found else {
                    continue;
                };
                if batched {
                    ops.push((index, copy, from, len, record, entry));
                } else {
                    let t = Instant::now();
                    let key = Arc::as_ptr(&copy) as usize;
                    picked.keep(index, key, &copy, [from, from + len], record, entry);
                    keep_ns += t.elapsed().as_nanos();
                }
            }
            if batched {
                let t = Instant::now();
                for (index, copy, from, len, record, entry) in ops.drain(..) {
                    let key = Arc::as_ptr(&copy) as usize;
                    picked.keep(index, key, &copy, [from, from + len], record, entry);
                }
                keep_ns += t.elapsed().as_nanos();
            }
            res[k] = keep_ns as f64 / f64::from(SLOTS);
            res[2 + k] = mirror_ns as f64 / f64::from(SLOTS);
        }
        println!("HEAP_SLOT_KEEP,{round},{:.0},{:.0},{:.0},{:.0}", res[0], res[1], res[2], res[3]);
    }
}
