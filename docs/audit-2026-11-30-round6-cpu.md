# Codebase audit (high) of exp/next, round 6: CPU ms, 2026-11-30

Scope: CPU time on the threads that set the frame rate, on `exp/next` at `e76fa87e` (`E:\Gta6\AnyXboxX-wt\next`). Items in the five earlier reports are left out:
- `docs/audit-2026-11-30.md`
- `docs/audit-2026-11-30-exp-next.md`
- `docs/audit-2026-11-30-round3.md`
- `docs/audit-2026-11-30-round4.md`
- `docs/audit-2026-11-30-round5-speed.md`

Since round 5, `exp/next` and the launcher have taken `SWEEP_ASYNC` (`321124e3`, `14ccfd3d`). That fixes round 5 #1.

## Method

The round started from a measured profile instead of from the code.

**The profile.** It is every counter line of one settled second of today's gpud run: `gpud_12.log`, 13:47 UTC, an `exp/train` build with every KEEP, at a dock-like view. Run settings: the launcher's tuned set plus `base.env`. Per frame:
- **Frame:** 13.0 fps, 76.7 ms, 11.6k draws, 13.6k binds.
- **Title threads, in our bind code:** 192.5 ms of CPU. Of that, descriptor tables 137.6 ms, the rest 49.2 ms, early textures 5.7 ms.
- **Tables:** 7.5k found ready, 6.7k made ready again (5.9k of them "not noted ready"), 19.8k made (143k slots).
- **Heap-buffers pass:** about one capped pass a frame, 17.3 ms. Of a 21.5 ms pass, plan is 14.5 ms. 52,955 slots are left over.
- **Write faults:** 5355 opened, 2772 let go by the page bit, 84,554 claim spins.
- **Submit-thread prep, 30.8 ms in all:**
  - batch_flush 11.8-13.0 (10.6 of it waiting for refreshes)
  - ask_once 5.5
  - stale_flights 3.9-4.1
  - run_other 4.9-5.1
  - card_before 1.3
  - sync_heaps 0.6-0.9
- **Relay:** 14.0 ms landing, of which 4.7-5.1 ms waiting for fetches.
- **Heap-sync worker:** 8.4 ms.

**The search.** Ten finders each took a group of those counters and traced them to code. Six verification passes then checked each claim against the code and the profile. Confirmed means the code does the work on a path that runs, and the estimate is the right order. Plausible means the code is as described, but the frequency or cost needs a measurement the profile does not have.

**Caveats.** Nothing was run. Every ms figure is an estimate from the counts in the profile and from the code. The profile build is `exp/train`. A few items live only there (heap-sync parts, `watch/per_submit.rs`, `watch/reservation/repeat.rs`), and their paths start with `AnyXboxX-wt/train/`.

Paths are relative to the repository root unless they start with `AnyXboxX-wt/train/`. `G/` stands for `third_party/victory/crates/victory-gpu/src/`.

## Findings, biggest CPU ms first

1. `G/draw.rs:5679` (plausible; title threads; 5-13 ms)
   When a table is made, any slot holding a view the current shader does not name sets `plain = false`, and the key leaves `ready_tables` (:5779-5785). The made-ready-again path (:5379-5452) checks only named slots, then stores the same key as ready.
   Effect: up to 5,865 tables a frame ("not noted ready") are rebuilt at about 2.4 us instead of a 0.12 us ready hit. No counter separates this cause from UAV and alias tables, which stay unready either way.
   Fix: dropping the removal is not identical. The key `(0, n, hash)` has no shader in it, so a second shader hitting the note would skip `readable()` on its own slots; the made-ready-again path has the same gap. The safe fix records the named slots in the note and checks them on a hit, behind a switch. First, split `TABLES[5]` by cause to size it.

2. `G/draw.rs:7116` (plausible; title threads; 3-10 ms)
   `readable()` calls `buffer_copy` for every buffer slot of every made and made-ready-again table, memo hit or not. That is `shadow::find` on the whole buffer (window-map locks and an Arc clone), sometimes `exact` and a second `find`, then `Shadow::refresh` taking the list's `deferred()` mutex for a HashSet insert.
   Effect: about 35k buffer slots a frame at 0.1-0.3 us each.
   Fix: carry the copy the memo resolved in `MemoEntry`, checked against the buffer epoch the memo already uses, with a per-list seen set. Output identical.

3. `G/heap_pass_cap.rs:85` (confirmed; one title thread; 3-6 ms)
   `cut()` runs inside the "plan" timer (`G/draw.rs:3130`). It appends the whole carry to the due slots, runs `sort_unstable` and dedup, partitions every slot through `left_to_draws`, sorts by age (:104), then rebuilds the carry and sorts it again (:119), allocating about five 0.85 MB Vecs.
   Effect: about one capped pass a frame (14 a second), each sorting about 53k slots three times to take 2048.
   Fix: keep the carry in (age, slot) order: a VecDeque plus a membership bitset that keeps the oldest age. The three sorts go and output is identical. The `left_to_draws` check per carried slot stays, since its answer can change between passes.

4. `G/descriptor/host.rs:3938` (confirmed; title threads; 2-4 ms)
   `release_many` holds the heap's `next` lock across the whole loop, and `clear_taken_with` locks `kept[index]` (`Vec<Mutex<Option<ID3D12Resource>>>`) for every released slot, empty or not. It runs on every list reset and chunk tail trim (`TABLE_FAST_ALLOC=1`).
   Effect: about 143k released slots a frame at 12-15 ns, plus misses on about 36k slot-lock cache lines last written by other workers. All of it holds `next`, which delays `dynamic_chunk` on the other workers (665 a frame).
   Fix: do the `kept` takes before locking `next` (the slots still belong to this list), or keep an occupancy bitmap so only occupied slots touch a mutex. Output identical. `KEEP_PER_LIST` does not help: it still locks every slot.

5. `G/host_card.rs:1133` (confirmed as wait time; relay thread; 4.7-5.1 ms)
   For each landing with kept pieces, the relay records a copy on its own queue, calls ExecuteCommandLists and Signal, then blocks in `WaitForSingleObject(event, INFINITE)` before it merges.
   Effect: 28.3 waits a frame. The console fence signals the title waits on are set only after them.
   Fix: `VICTORY_CARD_FETCH_INFLIGHT=1` (restart-only, off, never judged in a batch) merges from the compare's own slots, with no second submission; its doc calls the merge exact. Judge it alone: the compare then writes about 19.5 MB a frame over PCIe.

6. `G/host_flush.rs:71` (plausible; submit thread waits; 1.4-4 ms)
   `split_pass` pushes any step after a copy's long refresh into a new wide pass (`if !copy.steps.is_empty() { next.push(copy); }`).
   Effect: 68.9 passes for 40.9 flushes, so about 28 extra fork/join passes a frame. Each ends with a wait for the slowest helper, plus the wake and the spin.
   Fix: `VICTORY_FLUSH_PASS_MERGE=1` (Live, off) argues identical output (`G/host_pass_merge.rs:14-19`); judge it first. `FLUSH_ONE_PASS` carries the known worker-panic hang.

7. `G/texback.rs:583` (plausible; relay thread; 1.2-4.4 ms)
   With `OCEAN_READBACK` and `OCEAN_BACK_TILED` on and `TEXBACK_ASYNC` off, each of 14.7 copy-backs a frame runs `write(&landing)` on the relay, ahead of the `Late::Signal` items that follow it. Each does a `to_vec` of the read-back, `vec![0u8; size]`, a `copy_mapped` read of title memory, the tiling, and a `copy_mapped` write.
   Fix: tile straight from the mapped read-back, and skip the zeroing and the pre-read when the footprints cover the whole allocation. Output identical. `TEXBACK_ASYNC` is not identical: it has the documented wrong-jacket bug (`G/texback.rs:430-432`).

8. `G/heap_pass.rs:224` (confirmed; one title thread; 1-2 ms averaged)
   `net_take` does `due.extend_from_slice(part)` with no `left_to_draws` filter.
   Effect: each safety net (16 parts of 8192 every 256 passes) pushes about 131k slots, mostly left to draws, into the carry (left_most 62,111). The carry then drains at about 650 a pass for about 80 passes, so about a third of all passes pay item 3's cost. The base inflow of about 1,400 a pass alone would stay under the cap.
   Fix: drop left-to-draws slots from net parts. Not identical, since table slots are no longer looked at by the net. Own switch, ABAB.

9. `G/shadow.rs:6205` (plausible; helpers, inside stale_flights; 0.5-1.5 ms)
   `merge_under_writes` takes its slow path as launched. For each stale sub-range it runs `changed_runs` and `widen_to_words` (a Vec each), copies run by run with `MERGED[2].fetch_add` on every run, and takes `card.lock_side` plus `card_changed_runs`' `dirty` lock.
   Effect: 22.6k runs a frame for 0.30 MB.
   Fix: two existing Live switches, both off. `VICTORY_SHADOW_FAST=1` takes the fused AVX2 path at :6197 (bit-exact test `G/shadow_fast.rs:180`). `VICTORY_UNDER_SLOTS=1` takes the locks once per range; it was last judged only in a group under load. Judge each alone.

10. `G/watch/guard4k.rs:202` (plausible; heap-sync worker and title faults; ~3.3 ms worker)
    Each heap-sync guard take (37.7 a frame) makes every written 4 KiB heap page read-only again.
    Effect: about 436 pages a frame at about 7.5 us of VirtualProtect each. Every one faults again on the title's next write, though most slots on those pages are left to draws and never read.
    Fix: `VICTORY_GUARD_4K_KEEP` keeps pages open without missing a write, but process-wide; it was dropped at prep +1.45 ms. The same rule limited to `SHADER_HEAPS` ranges needs its own switch. Only the 0.67 ms submit wait on heap rounds is on the critical path; the re-faults are the rest.

11. `G/draw.rs:3030` (plausible; title threads; up to 1.4-2.7 ms)
    For every bind of a `SLOT_STRIDES` shader, `heap_buffers` opens a `hitch::span`, walks the heaps and calls `strides_gpu()`. Then `list.first_use(ONCE)` (deferred mutex plus HashSet insert) returns `Some(gpu)` for every bind after the list's first.
    Fix: cache `gpu` per list and check it before the span and the lock. Output identical. The profile does not count `SLOT_STRIDES` binds, so the estimate is an upper bound.

12. `G/draw.rs:2842` (plausible; title threads; 0.5-2 ms)
    `root_uav` makes three trips to the list's lock per bind:
    - a map lookup and Arc clone, then `refresh` (deferred lock and set probe);
    - `gpu_writes`, which under `CLAMP_AFTER_WRITER=1` takes the deferred lock again for `San::wrote`'s std SipHash HashMap insert (`G/indirect.rs:416-426`);
    - round 5 #6's `defer_gpu_write`.
    Fix: one deferred lock for all three, and the `bind_hash` hasher for `San`. Output identical.

13. `G/host_card.rs:496` (plausible; submit thread; 0.5-0.8 ms)
    The compare already has a bitmask of changed dwords. It is expanded into about 24.4k (offset, len) runs, pushed one by one into `card.dirty` (`G/shadow.rs:7342-7351`), joined (`G/shadow.rs:1384`), cut into 1514 4 KiB blocks, then re-expanded into 512-byte masks by `masked_blocks_slices`/`block_mask_into` in `card_before`.
    Fix: OR the mask into a per-copy block-to-mask map. Same bytes go up.

14. `G/watch.rs:4252` (plausible; title and helper threads; unmeasured)
    `protect_claimed` claims every block of its range, including clean blocks it skips, and releases them only on return unless `CLAIM_NARROW` (off) is set.
    Effect: title faults on early blocks spin through later runs' VirtualProtect and alias work (84,554 claim spins a frame), and other walks miss those claims (90.9 blocks a frame left written and copied whole).
    Fix: release each run's claims as it finishes, and clean blocks at once. Output identical. This is the release half of `GUARD_CLAIM_NARROW`, which was judged inconclusive as a whole, so it needs its own switch. `guard_split`'s ClaimWaitUs would size it.

15. `G/watch.rs:4123` (plausible; guard walks; 0.2-0.6 ms)
    For every block a guard walk closes, `cover_aliases_claimed` calls `inplace::aliases_in_range`, which takes the global `VIEWS` mutex (`G/inplace.rs:381`, `:499`) with the block claim still held. It almost always finds nothing.
    Fix: `VICTORY_GUARD_ALIAS_SKIP=1` (Live, off) answers from a lock-free bitmap with identical output. It was dropped only as part of a three-switch group and never judged alone.

16. `G/host.rs:5426` (plausible; title threads; 0.3-0.8 ms)
    `*self.deferred() = Deferred::default();` on about 260 list resets a frame throws away the capacity of about 15 containers, plus San's four std HashMaps, all regrown during the next recording.
    Fix: clear each field in place with an exhaustive destructure, as `State::reset` does. Output identical.

17. `G/watch.rs:3136` (plausible; heap-sync worker; 0.6-1.0 ms)
    `Tracked::take` builds a Vec of every page in the heap ever written (`written_in`) and checks each against a locked BTreeMap of seen stamps. That is about 650 pages on each of 37.7 takes a frame, for about 11 changed pages a pass.
    Fix: a dense `Vec<u64>` per heap. Output identical.

18. `G/descriptor/host.rs:3568` (plausible; heap-sync worker; 0.5-1 ms)
    Each of 40 heap-sync passes scans every slot of each handed-back 64 KiB page (two atomic loads a slot): 421k slots a frame. About 88.5% come back left to draws, mostly on the same pages each pass.
    Fix: memoise "all left" per (heap, page, frame) with `retry_at`, keyed on the Live `tabled_out`/`sync_tables` switches. Identical, since stamps only move forward within a frame.

19. `G/watch.rs:5190` (confirmed; title threads; 0.25-0.4 ms)
    `open_faulted_untimed` always runs `Instant::now()` and `elapsed()` around `guards_shard::read_one` to feed `P6_FAULT_WAIT_NS`. That is about 16k QueryPerformanceCounter reads a frame for 8.1k faults.
    Fix: time it only when `guard_split` or `refresh_prof` is on. Output identical; the "0.67 ms waiting" figure goes away.

20. `G/watch.rs:5191` (plausible; title threads; 0.15-0.3 ms plus claim contention)
    With `GUARD_4K=1` and `FAULT_TRUST=1`, a fault takes `guards_shard::read_one` and `ClaimOne::wait` (:5221) before `G/watch/guard4k.rs:125-127` checks the page's OPEN bit. That check lets 2,772 faults a frame go at once.
    Fix: test the bit before the claim. The worst case is a repeat fault, which `fault_trust::again` routes to the claimed path. It must still require the block to be protected and not aliased, so only the claim, not `read_one`, can be skipped.

21. `G/host.rs:3990` (plausible; relay; about 1 ms of signal latency)
    `relay_land` runs `relay_card_back`, `relay_hand_back` and `copy_back_done` for all landed plans before the item loop that sets `Late::Signal` fences.
    Effect: at 1.42 flights per landing, a signal behind the first flight waits for the rest.
    Fix: cut a landing after the signals that follow its first Run, which is what already happens when flights complete apart. The cross-flight `copy_back_done` ordering (:4011) needs care. This is latency, not CPU.

22. `G/host.rs:4946` (plausible; submit thread; 0.15-0.4 ms)
    `declared_writes` (`G/host_late.rs:941-983`) runs after `let prepared = Instant::now()`, so no prep part counts it. It is the third collection of the same writes per submission; the others are `joinable` (`G/host.rs:3533`) and `card_before` (`G/host_card.rs:361-379`). Each locks every list's `deferred()`, uses SipHash, and dedups with an O(n^2) `dst.contains`. The preparing breakdown leaves 2.2 ms of 30.8 unaccounted.
    Fix: build the per-copy map once in `submit` and pass it to all three. Output identical.

23. `tools/lancer_victory.ps1:310` (confirmed; 0 ms, wrong comments)
    Two tuned switches do nothing as launched, and their comments claim effects they do not have:
    - `PORT_CBV=1` ("skips ~22k scratch copies/frame") reads 0 table CBVs in place. Every table CBV hits `!copies && !any_in_place()` at `G/table_cbv_fast.rs:412`, and `any_in_place` stays 0 without `PORT_CONSTANTS` or `INPLACE`; the profile shows 25,456 copied as before. It still makes shaders read constants as per-dword raw loads (round 5 #19).
    - `ASK_QUIET=8` (:270) is never read: `G/watch.rs:2207` returns into `reservation::ask` before `quiet_frames()` (`G/watch/reservation/quiet.rs:9-11` says so).
    Fix: correct the comments. Judge `PORT_CBV=0` in its own request, since it changes the shader key.

24. `AnyXboxX-wt/train/third_party/victory/crates/victory-gpu/src/watch/per_submit.rs:82` (confirmed; dead switch)
    `ask_shared`, `ask_once_shared` and `handed_over` are marked `#[allow(dead_code)] // submitpipe's host side (#448) calls it`, and nothing outside the module and its tests calls them. So `VICTORY_ASK_SHARE=1`, the only cut of the re-walked write-watch pages that keeps answers identical, changes nothing. The wiring is only in `AnyXboxX-coord/submitpipe/dev/ask_share_wiring.patch`, and any ABAB of the switch is a no-op until it lands.

25. `AnyXboxX-wt/train/third_party/victory/crates/victory-gpu/src/watch/reservation/repeat.rs:44` (confirmed; submit thread; ~1 ms every 8th frame)
    With no switch, one frame in 8 does a SipHash `HashMap<usize,bool>` insert for every 64 KiB page walked (about 40k), from `run()` with `JOURNAL.write()` held (`watch/reservation.rs:289`, `:367`). Refresh workers' `asked()`/`covered()` wait on that lock.
    The line also keys "this frame" on `frame::current()`, the title's origin ticks, not `queue::presented()`, so its "71.6% walked already" is probably high.
    Fix: a dense bitmap keyed on `presented()`. Diagnostics only.

## Plausible but small, left out of the top 25

- `G/host_flush.rs:65-69`: long refreshes are cut into 1 MiB tasks, most of which find themselves clean (7461 pieces a frame). That is 0.2-0.45 ms of wall time spread over 17 threads. Testing each piece on the beside thread would be worse; only one whole-range test that splits into dirty runs helps.
- `G/host_card_rec.rs:251-252`, `:611-612`: the card sync and compare lists are reset on `victory-send` inside each job (about 0.9 ms of send-thread time). The submit thread waits on that thread only 0.08 ms, so prep gains under 0.1 ms; each submission would start about 22 us earlier.
- `G/draw.rs:5323-5338`: the 2.2k tables "at a new address" look their views up twice. Most of that is round 5 #11 (`MIRROR_KNOWN`); about 0.8 ms is left.
- `G/host.rs:6037` via `G/heap_pass.rs:590-597`: the heap pass's spans phase takes the uncontended `deferred()` lock per copy (5175). About 0.1-0.2 ms.
- `G/host_ask.rs:76`: a fresh SipHash map per submission for spans. `VICTORY_ASK_SPANS_KEPT=1` (Live, off) fixes it with identical output, but saves only 0.1-0.15 ms.

## Refuted this round
- `G/shadow_wide_wake.rs:82-90`: a flush run wakes its 16 helpers with one `notify_all`, not 16 `notify_one` calls; the 1323 "wakes" count it as 16.
- `G/descriptor/host/view_memo.rs:184`: the shared buffer epoch is checked lazily; only 106 stale misses a frame, about 0.1-0.3 ms, not 2 ms.
- `G/descriptor/host.rs:3981` (one Box and lock per retired object) and `G/host.rs:6521` (QueryInterface in `keep`): parts of round 5 #12 and the round 5 left-out `keep` item.
- `G/table_cbv_fast.rs:492-496`: with `PORT_CBV` on, CBVs of any size 1-65536 are reused; the 256-multiple rule applies only with the port off.

## Numbers worth adding to the counter lines
- **Table-unready split:** `TABLES[5]` split by cause (UAV, alias, unnamed slot), to size item 1.
- **Root UAV binds** per frame, for item 12.
- **`SLOT_STRIDES` binds** per frame, for item 11.
- **Claim waits:** `guard_split`'s ClaimWaitUs in a normal run, for items 14 and 20.
- **`cut` timer:** its own timer inside "plan", for item 3.
