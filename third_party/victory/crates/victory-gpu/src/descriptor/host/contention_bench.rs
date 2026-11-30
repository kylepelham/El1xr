//! (entryhitch, #16) Fresh-table costs with several recording threads at
//! once: each thread records its own host list, as the title's recording
//! threads do (8 in the CPU logs), against the shared host view heap, the
//! shared title buffers and the shared view table. Per component, ns per
//! op with 1 thread against N threads; the difference is time lost to the
//! other threads (lock waits and cache lines moving between cores).
//! CPU-only descriptor writes (nothing submitted). Run alone:
//! `cargo test -p victory-gpu --release --lib view_cache::contention_bench -- --ignored --nocapture`.

use std::sync::Barrier;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::super::{HostHeap, fast_alloc, view_memo};
use super::*;
use crate::table_cbv_fast::{self, PendingCbvFills, TableCbvSlab};

const THREADS: [usize; 3] = [1, 4, 8];

/// Runs `op(thread, i)` `iters` times on each of `threads` threads started
/// together; `setup(thread)` runs on the thread before the barrier and its
/// result is passed to `op`. Mean over threads of ns per op, best of 3.
fn run<S>(
    threads: usize,
    iters: u32,
    setup: impl Fn(usize) -> S + Sync,
    op: impl Fn(&mut S, u32) + Sync,
    teardown: impl Fn(&mut S) + Sync,
) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..3 {
        let barrier = Barrier::new(threads);
        let total = AtomicU64::new(0);
        std::thread::scope(|scope| {
            for t in 0..threads {
                let (barrier, total, setup, op, teardown) =
                    (&barrier, &total, &setup, &op, &teardown);
                scope.spawn(move || {
                    let mut state = setup(t);
                    barrier.wait();
                    let started = std::time::Instant::now();
                    for i in 0..iters {
                        op(&mut state, i);
                    }
                    total.fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
                    teardown(&mut state);
                });
            }
        });
        let ns = total.load(Relaxed) as f64 / threads as f64 / f64::from(iters);
        best = best.min(ns);
    }
    best
}

fn line(name: &str, per_frame: f64, at: impl Fn(usize) -> f64) {
    let ns: Vec<f64> = THREADS.iter().map(|&t| at(t)).collect();
    let lost = (ns[ns.len() - 1] - ns[0]).max(0.0);
    println!(
        "CONTENTION_BENCH,{name},{},{lost:.1},{:.2}",
        ns.iter()
            .map(|n| format!("{n:.1}"))
            .collect::<Vec<_>>()
            .join(","),
        lost * per_frame / 1e6,
    );
}

/// A title descriptor record naming view table entry `i` (generation 0: a
/// plain view, read under the view table's lock).
fn records(n: usize) -> Vec<[u32; 8]> {
    (0..n)
        .map(|i| [super::super::super::VIEW_TAG, i as u32, 0, 0, 0, 0, 0, 0])
        .collect()
}

static SHARED_STAT: AtomicU64 = AtomicU64::new(0);

#[test]
#[ignore = "timing; run alone"]
fn table_contention() {
    let Some(h) = crate::host::host() else {
        return;
    };
    let Some(heap) = HostHeap::new(false, 64) else {
        return;
    };
    let heap = &heap;
    let heap_addr = std::ptr::from_ref(heap) as usize;
    let title_cbv = super::tests::TitleBuffer::new(0x7e57_cc01);
    let cbv_base = title_cbv.address();
    let title_buf = super::tests::TitleBuffer::new(0x7e57_cc02);
    let (buf_view, _) = title_buf.view();
    let image = crate::resource::test_lazy_texture();
    let tex_view = View::Shader(image as usize, None);
    let image_at = image as usize;
    let recs = records(64);
    let rec_at = |i: u32| recs[(i & 63) as usize].as_ptr() as u64;
    // A shadow made before the threads start, as the game's are.
    drop(crate::shadow::find(cbv_base, 512));

    println!(
        "CONTENTION_BENCH,component,ns@1,ns@4,ns@8,lost ns/op @8,ms/frame lost @8 (04_cpu counts)"
    );

    // Per frame in train_b5s_hl/04_cpu: ~8,000 made tables (~50,000 slots),
    // 10,869 table CBVs, ~100,000-195,000 view table read holds.
    const TABLES: f64 = 8_000.0;
    const CBVS: f64 = 10_869.0;
    const VIEW_HOLDS: f64 = 150_000.0;

    // 0. The two read-mostly tables behind `VICTORY_SHARDED_READ_LOCKS`, as big-reader locks in
    //    both modes in this one process (the real tables below follow the switch as set).
    println!("CONTENTION_BENCH,VICTORY_SHARDED_READ_LOCKS={},,,,,", u8::from(crate::brlock::on()));
    let view_table = crate::brlock::BrLock::new(
        (0..4096u32).map(|i| (View::Shader(0x1000 + i as usize, None), i)).collect::<Vec<_>>(),
    );
    let buffer_map = crate::brlock::BrLock::new(
        (0..2048u64)
            .map(|i| ((0x1_0000_0000 + i * 0x1_0000, i as usize), (0x1_0000_0000 + i * 0x1_0000 + 0x8000, std::sync::Arc::new(i))))
            .collect::<std::collections::BTreeMap<_, _>>(),
    );
    for sharded in [false, true] {
        let shards = if sharded { "16 shards" } else { "1 shard (as before)" };
        line(&format!("view table read, {shards}"), VIEW_HOLDS, |t| {
            run(
                t,
                100_000,
                |_| (),
                |_, i| {
                    let views = view_table.read_in(sharded);
                    let at = (i.wrapping_mul(2_654_435_761) & 4095) as usize;
                    let (view, generation) = &views[at];
                    std::hint::black_box((*generation == at as u32).then(|| view.clone()));
                },
                |_| {},
            )
        });
        line(&format!("buffer map find + Arc, {shards}"), CBVS + 25_840.0, |t| {
            run(
                t,
                50_000,
                |_| (),
                |_, i| {
                    let map = buffer_map.read_in(sharded);
                    let address = 0x1_0000_0000 + u64::from(i.wrapping_mul(2_654_435_761) & 2047) * 0x1_0000 + 0x100;
                    let found = map
                        .range(..=(address, usize::MAX))
                        .rev()
                        .take(64)
                        .find(|(_, e)| e.0 >= address + 256)
                        .map(|(_, e)| e.1.clone());
                    std::hint::black_box(found);
                },
                |_| {},
            )
        });
        let write_ns = run(
            1,
            20_000,
            |_| (),
            |_, i| {
                buffer_map.write_in(sharded).get_mut(&(0x1_0000_0000, 0)).unwrap().0 += u64::from(i & 1);
            },
            |_| {},
        );
        println!("CONTENTION_BENCH,write side alone {shards},{write_ns:.1},,,,");
    }

    // 1. The host heap's dynamic slots: one `dynamic(8)` per table (its
    //    `next` lock and two clock reads), released when the list is done.
    line("dynamic(8) per table (heap next lock)", TABLES, |t| {
        run(
            t,
            20_000,
            |_| Vec::<(u32, u32)>::with_capacity(128),
            |ranges, _| {
                ranges.push((heap.dynamic(8).unwrap(), 8));
                if ranges.len() == 128 {
                    heap.release_many(heap.id(), ranges);
                    ranges.clear();
                }
            },
            |ranges| heap.release_many(heap.id(), ranges),
        )
    });
    line("dynamic(8) per table, FAST_ALLOC chunk", TABLES, |t| {
        run(
            t,
            20_000,
            |_| {
                (
                    fast_alloc::DynamicChunk::default(),
                    Vec::<(usize, u64, u32, u32)>::new(),
                    0u32,
                )
            },
            |(chunk, entries, n), _| {
                chunk.alloc_fast(heap_addr, heap, 8, entries).unwrap();
                *n += 1;
                if *n == 128 {
                    let r: Vec<(u32, u32)> = entries.iter().map(|e| (e.2, e.3)).collect();
                    heap.release_many(heap.id(), &r);
                    entries.clear();
                    chunk.clear();
                    *n = 0;
                }
            },
            |(chunk, entries, _)| {
                let r: Vec<(u32, u32)> = entries.iter().map(|e| (e.2, e.3)).collect();
                heap.release_many(heap.id(), &r);
                chunk.clear();
            },
        )
    });

    // 2. `shadow::find` of a constant buffer every thread's draws use (the
    //    BUFFERS read lock and the copy's reference count).
    line("shadow::find shared CBV (BUFFERS + Arc)", CBVS, |t| {
        run(
            t,
            50_000,
            |_| (),
            |_, i| {
                std::hint::black_box(crate::shadow::find(cbv_base + u64::from(i & 31) * 16, 512));
            },
            |_| {},
        )
    });

    // 3. The view table's read lock (`descriptor::view`).
    line("descriptor::view (VIEWS read lock)", VIEW_HOLDS, |t| {
        run(
            t,
            100_000,
            |_| (),
            |_, i| {
                std::hint::black_box(crate::descriptor::view(rec_at(i)));
            },
            |_| {},
        )
    });

    // 4. A slot's kept resource (own slots: a lock per slot).
    line("keep_ref own slot (kept)", 50_000.0, |t| {
        run(
            t,
            100_000,
            |_| heap.dynamic(8).unwrap(),
            |first, i| heap.keep_ref(*first + (i & 7), &title_buf_resource(&buf_view)),
            |first| heap.release_many(heap.id(), &[(*first, 8)]),
        )
    });

    // 5. The list's scratch and deferred locks (own list each).
    line("scratch_held+defer_constants (own list)", CBVS, |t| {
        run(
            t,
            20_000,
            |_| h.new_list().unwrap(),
            |list, i| {
                if i % 2048 == 0 {
                    list.close();
                    list.reset();
                }
                let (_, _, to) = list.scratch_held(512).unwrap();
                list.defer_constants(to, cbv_base as *const u8, 512);
            },
            |list| {
                list.close();
                list.reset();
            },
        )
    });

    // 6. A counter every thread adds to (TABLES, port_cbv STATS, ...).
    line("shared stat fetch_add", TABLES * 4.0, |t| {
        run(
            t,
            200_000,
            |_| (),
            |_, _| {
                SHARED_STAT.fetch_add(1, Relaxed);
            },
            |_| {},
        )
    });

    // 7. A texture's host side, as `readable` asks for it (its lock).
    line("resource::host_side shared texture", TABLES * 2.0, |t| {
        run(
            t,
            100_000,
            |_| (),
            |_, _| {
                std::hint::black_box(crate::resource::host_side(image_at as crate::object::This));
            },
            |_| {},
        )
    });

    // 7b. The same read with `VICTORY_HOST_SIDE_FAST` (each thread's cache).
    line("resource::host_side shared texture, HOST_SIDE_FAST", TABLES * 2.0, |t| {
        run(
            t,
            100_000,
            |_| (),
            |_, _| {
                std::hint::black_box(crate::resource::test_host_side_fast(image_at as crate::object::This));
            },
            |_| crate::resource::host_side_fast::forget(),
        )
    });

    // 4b. A fresh table's slots keeping one shared resource: per slot (lock, AddRef, and the
    //     Release when the slots go back) against `VICTORY_KEEP_PER_LIST` (once per list).
    for per_list in [false, true] {
        let name = if per_list { "keep_ref fresh slots, KEEP_PER_LIST" } else { "keep_ref fresh slots + release (as before)" };
        line(name, 50_000.0, |t| {
            run(
                t,
                20_000,
                |_| (h.new_list().unwrap(), heap.dynamic(8).unwrap(), title_buf_resource(&buf_view)),
                |(list, first, res), i| {
                    let slot = *first + (i & 7);
                    if per_list {
                        let _scope = super::super::keep_per_list::Scope::new_forced(list);
                        heap.keep_ref(slot, res);
                    } else {
                        heap.keep_ref(slot, res);
                        heap.keep(slot, None);
                    }
                    if i % 4096 == 4095 {
                        list.close();
                        list.reset();
                    }
                },
                |(list, first, _)| {
                    heap.release_many(heap.id(), &[(*first, 8)]);
                    list.close();
                    list.reset();
                },
            )
        });
    }

    // 8. The view memo (each thread its own).
    line("view memo hit (thread's own)", 50_000.0, |t| {
        run(
            t,
            100_000,
            |_| {
                let memo = view_memo::ViewMemo::new().unwrap();
                let first = heap.dynamic(8).unwrap();
                (memo, view_memo::CopyBatch::new(), first)
            },
            |(memo, batch, first), i| {
                let dst = *first + (i & 7);
                memo.resolve_slot(
                    5,
                    [super::super::super::VIEW_TAG, 0x7c_6000 + (i & 3), 1],
                    &tex_view,
                    dst,
                    heap.cpu(dst),
                    batch,
                    true,
                    true,
                    |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                    |res| heap.keep_ref(dst, res),
                );
                if i & 7 == 7 {
                    batch.flush_raw(
                        &h.device,
                        heap.cpu,
                        heap.step as usize,
                        memo.start,
                        memo.step,
                    );
                }
            },
            |(_, _, first)| heap.release_many(heap.id(), &[(*first, 8)]),
        )
    });

    // 9. Whole fresh tables of the 04_cpu mix: 8 slots (2 CBVs, 2 texture
    //    and 2 buffer views from the memo, 2 nulls), 8 view lookups, the
    //    texture's host side twice, 4 shared counters.
    let (tex_ref, buf_ref) = (&tex_view, &buf_view);
    let table = |fast: bool| {
        move |t: usize| {
            run(
                t,
                3_000,
                |_| {
                    let list = h.new_list().unwrap();
                    (
                        list,
                        view_memo::ViewMemo::new().unwrap(),
                        view_memo::CopyBatch::new(),
                        fast_alloc::DynamicChunk::default(),
                        Vec::<(usize, u64, u32, u32)>::new(),
                        TableCbvSlab::default(),
                        PendingCbvFills::new(),
                        Option::<u64>::None,
                    )
                },
                |(list, memo, batch, chunk, entries, slab, fills, epoch), i| {
                    if i % 256 == 0 {
                        let r: Vec<(u32, u32)> = entries.iter().map(|e| (e.2, e.3)).collect();
                        heap.release_many(heap.id(), &r);
                        entries.clear();
                        chunk.clear();
                        slab.clear();
                        table_cbv_fast::forget(1000 + i as u64);
                        list.close();
                        list.reset();
                    }
                    for k in 0..8 {
                        std::hint::black_box(crate::descriptor::view(rec_at(i * 8 + k)));
                    }
                    let first = if fast {
                        chunk.alloc_fast(heap_addr, heap, 8, entries).unwrap()
                    } else {
                        let first = heap.dynamic(8).unwrap();
                        entries.push((heap_addr, heap.id(), first, 8));
                        first
                    };
                    for c in 0..2u32 {
                        let address = cbv_base + u64::from(c * 512 + (i & 31) * 16);
                        if fast {
                            if crate::shadow::any_in_place() {
                                std::hint::black_box(crate::shadow::find(address, 512));
                            }
                            table_cbv_fast::bind_scratch_cbv(
                                1000 + u64::from(i / 256 * 256),
                                list,
                                heap,
                                first + c,
                                address,
                                512,
                                list.cbv_epoch(),
                                true,
                                epoch,
                                slab,
                                fills,
                            );
                        } else {
                            std::hint::black_box(crate::shadow::find(address, 512));
                            SHARED_STAT.fetch_add(1, Relaxed);
                            let (buf, gpu, to) = list.scratch_held(512).unwrap();
                            list.defer_constants(to, address as *const u8, 512);
                            heap.constant_raw_at(first + c, &buf, gpu, 512);
                        }
                    }
                    for k in 0..2u32 {
                        for (j, view) in [(2, tex_ref), (4, buf_ref)] {
                            let dst = first + j + k;
                            memo.resolve_slot(
                                6,
                                [super::super::super::VIEW_TAG, 0x7c_7000 + j * 2 + k, 1],
                                view,
                                dst,
                                heap.cpu(dst),
                                batch,
                                true,
                                true,
                                |b, sb, ss| {
                                    b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss)
                                },
                                |res| heap.keep_ref(dst, res),
                            );
                        }
                        std::hint::black_box(crate::resource::host_side(image_at as crate::object::This));
                    }
                    if fast {
                        heap.make_null_dynamic_run(first + 6, 2);
                        fills.flush(list);
                    } else {
                        heap.make_null(first + 6);
                        heap.make_null(first + 7);
                    }
                    batch.flush_raw(
                        &h.device,
                        heap.cpu,
                        heap.step as usize,
                        memo.start,
                        memo.step,
                    );
                    SHARED_STAT.fetch_add(1, Relaxed);
                    SHARED_STAT.fetch_add(8, Relaxed);
                },
                |(list, _, _, chunk, entries, slab, _, _)| {
                    let r: Vec<(u32, u32)> = entries.iter().map(|e| (e.2, e.3)).collect();
                    heap.release_many(heap.id(), &r);
                    chunk.clear();
                    slab.clear();
                    list.close();
                    list.reset();
                },
            )
        }
    };
    line(
        "whole 8-slot table, switches off (VIEW_MEMO on)",
        TABLES,
        table(false),
    );
    line(
        "whole 8-slot table, FAST_ALLOC+CBV_FAST",
        TABLES,
        table(true),
    );

    drop(title_cbv);
    drop(title_buf);
    crate::resource::test_release_texture(image);
}

/// The host copy a buffer view shows (for `keep_ref`).
fn title_buf_resource(view: &View) -> ID3D12Resource {
    thread_local! {
        static RES: std::cell::OnceCell<ID3D12Resource> = const { std::cell::OnceCell::new() };
    }
    RES.with(|r| {
        r.get_or_init(|| {
            let address = match view {
                View::Placed(_, _, desc) => u64::from(desc[10]) | u64::from(desc[11]) << 32,
                _ => 0,
            };
            crate::shadow::find(address, 256)
                .expect("title buffer copy")
                .buffer
                .clone()
        })
        .clone()
    })
}

/// (`VICTORY_TABLE_VIEW_MEMO_KEEP`) Per-slot cost of fresh tables' views through each thread's
/// memo when every list begins afresh against when entries outlive the list: lists of 64 slots
/// drawn from 512 records (buffer and texture views, through the global view cache as in the
/// game), each list another recording.
#[test]
#[ignore = "timing; run alone"]
fn memo_keep_costs() {
    let Some(h) = crate::host::host() else {
        return;
    };
    let Some(heap) = HostHeap::new(false, 64) else {
        return;
    };
    let heap = &heap;
    let title_buf = super::tests::TitleBuffer::new(0x7e57_cd01);
    let (buf_view, _) = title_buf.view();
    let image = crate::resource::test_lazy_texture();
    let tex_view = View::Shader(image as usize, None);
    let (buf_ref, tex_ref) = (&buf_view, &tex_view);
    const RECORDS: u32 = 512;
    const PER_LIST: u32 = 64;
    for keep in [false, true] {
        line(
            &format!("memo slot, lists of 64 from 512 records, MEMO_KEEP={}", u8::from(keep)),
            42_000.0,
            |t| {
                run(
                    t,
                    PER_LIST * 300,
                    |thread| {
                        let mut memo = view_memo::ViewMemo::new().unwrap();
                        memo.set_keep(keep);
                        (memo, view_memo::CopyBatch::new(), heap.dynamic(PER_LIST).unwrap(), thread as u64)
                    },
                    |(memo, batch, first, thread), i| {
                        let list = i / PER_LIST;
                        let s = i % PER_LIST;
                        let recording = (*thread + 1) << 32 | u64::from(list) + 1;
                        let record = (list * 37 + s * 13) % RECORDS;
                        let view = if record % 4 == 0 { tex_ref } else { buf_ref };
                        let dst = *first + s;
                        memo.resolve_slot(
                            recording,
                            [super::super::super::VIEW_TAG, 0x7d_0000 + record, 1],
                            view,
                            dst,
                            heap.cpu(dst),
                            batch,
                            true,
                            true,
                            |b, sb, ss| b.flush_raw(&h.device, heap.cpu, heap.step as usize, sb, ss),
                            |_| {},
                        );
                        if s % 8 == 7 {
                            batch.flush_raw(&h.device, heap.cpu, heap.step as usize, memo.start, memo.step);
                        }
                    },
                    |(_, _, first, _)| heap.release_many(heap.id(), &[(*first, PER_LIST)]),
                )
            },
        );
    }
    drop(title_buf);
    crate::resource::test_release_texture(image);
}

/// (tablereuse, `VICTORY_VIEW_CACHE_FAST`) A global view cache hit on one texture every thread
/// reads (each thread its own key, so the shard locks are the threads' own), locked against the
/// thread's host copy cache. Run alone:
/// `cargo test -p victory-gpu --release --lib view_cache_fast_costs -- --ignored --nocapture`.
#[test]
#[ignore = "timing; run alone"]
fn view_cache_fast_costs() {
    let Some(cache) = super::cache() else {
        return;
    };
    let Some(h) = crate::host::host() else {
        return;
    };
    let image = crate::resource::test_lazy_texture();
    let view = View::Shader(image as usize, None);
    // Records new to a thread's memo, per frame (VIEW_MISS_DIAG, train, dock).
    const PER_FRAME: f64 = 20_000.0;
    for fast in [false, true] {
        let name = if fast {
            "view cache hit, shared texture, VIEW_CACHE_FAST"
        } else {
            "view cache hit, shared texture (locked, as before)"
        };
        line(name, PER_FRAME, |threads| {
            run(
                threads,
                20_000,
                |t| {
                    super::super::view_cache_fast::force_for_test(Some(fast));
                    crate::resource::host_side_fast::forget();
                    // SAFETY: a heap the card does not see; one slot written per op.
                    let heap: ID3D12DescriptorHeap = unsafe {
                        h.device
                            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                                NumDescriptors: 1,
                                ..Default::default()
                            })
                            .unwrap()
                    };
                    // SAFETY: as above.
                    let to = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
                    let key = [super::super::super::VIEW_TAG, 0x7f_9000 + t as u32, 21];
                    (heap, to, key)
                },
                |(_, to, key), _| {
                    std::hint::black_box(cache.copy_texture_memo(&view, *key, *to));
                },
                |_| {
                    super::super::view_cache_fast::force_for_test(None);
                    crate::resource::host_side_fast::forget();
                },
            )
        });
    }
    crate::resource::test_release_texture(image);
}
