# Codebase audit (high) of exp/next, round 5: speed, 2026-11-30

Scope: frame rate and stutter only, on `exp/next` at `5a9b532a` (`E:\Gta6\AnyXboxX-wt\next`). Items in the four earlier reports are left out:
- `docs/audit-2026-11-30.md`
- `docs/audit-2026-11-30-exp-next.md`
- `docs/audit-2026-11-30-round3.md`
- `docs/audit-2026-11-30-round4.md`

The structural levers in `AnyXboxX-coord/perfaudit/AUDIT.md` sections 11-21 are also left out: staged submit prep, title descriptors read in place, table reuse, and moving the heap pass off the title thread. This round looks for specific wasted work inside the paths those levers name.

Configuration judged: the `$tuned` block of `tools/lancer_victory.ps1` (lines 249-467) plus `AnyXboxX-coord/serve/base.env`. That is what gpud and the launcher run. A path behind a switch that neither sets, and that is off by default, was not counted.

Method: ten read-only finder passes, one per stage of the frame:
- descriptor tables
- the rest of the bind path
- the heap-buffers pass
- write faults and ask_once
- submit-thread prep
- uploads and copy-back
- send, present and pacing
- our GPU passes
- translated shader cost
- hitches

Then seven verification passes. Confirmed: the code does the wasted work as described, on a path that runs. Plausible: it does, but how often or how much depends on something the code does not show. Nothing was run, so every ms figure is an estimate from the code or from the perfaudit numbers.

Paths are relative to the repository root unless they start with `AnyXboxX-coord/`. `G/` stands for `third_party/victory/crates/victory-gpu/src/` and `S/` for `third_party/victory/crates/victory-shader/src/`.

## Findings, biggest win first

1. `AnyXboxX-coord/serve/base.env:27` (confirmed)
   `VICTORY_SWEEP_ASYNC`, `HOT_SWITCHES`, `HOT_SHADERS` and `DROP_SPLIT` are KEEPs in base.env, but `git grep` finds none of them on `exp/next`. `SWEEP_ASYNC` exists only in `b2236b0d`, which is on `exp/train` and `exp/perfcpu`. None of the four is in the launcher.
   Effect: exp/next builds and the launcher still run the forced settle at `G/host.rs:4675` every 1.5 s (`G/sweep_every.rs:19`). `sweep_every.rs` measured those frames at 36-82 ms. gpud does not show it because it runs `exp/train`.
   Fix: merge `b2236b0d` and the other KEEPs into `exp/next` and add them to the launcher. `VICTORY_SWEEP_ASIDE` (on exp/next, off) moves the same sweep to its own thread.

2. `G/heap_pass.rs:400` (confirmed)
   With `HEAP_PASS_DIRTY=1` and `HEAP_SCAN_EVERY=16`, dirty heap pages are only taken on scan passes (`G/draw.rs:3065`; `G/descriptor.rs:160` clears on read), so 16 frames of writes build up. `ORPHANS_EVERY = 16` (:424) and the start of the 256-pass safety net fall on the same pass. `HEAP_PASS_CAP=2048` does not bound it, because `HEAP_PASS_CAP_INDEX=1` exempts index-picked slots (`G/heap_pass_cap.rs:97-101`).
   Effect: one title worker gets the whole ~36 ms pass about every 16th frame (AUDIT section 17: 1.2 a second), while the other 15 passes are light.
   Fix: take the dirty pages every pass, scan 1/16 of the dirty slot ranges by slot index, and move orphans to `pass % 16 == 8`. Same total work in passes of about 2-3 ms. Not frame-identical: a slot is taken up to 15 frames sooner, never later.

3. `S/emit/lower.rs:3250` (confirmed, GPU)
   With `VICTORY_MEMORY_FAULT_ON_MISS` unset, `memory_lookup` ends every raw-address title-memory access (`global_*` through `SLOT_MEMORY`, and `s_load` through the same slot) with an unconditional per-lane `rawBufferStore` to `SLOT_FAULTS`. That buffer is `host.shared_buffer`, a CUSTOM L0 heap (`G/memory.rs:193`, `G/host.rs:9252`). With `DIR_VRAM` off, the directory entry is also read from host memory.
   Effect: every wave of every such access writes one dword across PCIe and reads its directory over the bus.
   Fix: set `VICTORY_MEMORY_FAULT_ON_MISS=1`; its module header says the sink is never read, so output is identical. Judge `VICTORY_MEMORY_DIR_VRAM=1` separately. Each in its own request, as shader-key switches.

4. `G/shadow.rs:7474` (confirmed)
   `card_merge_relay` reads the title bytes for the span from the first to the last changed lane (:7381-7382), merges, and writes the whole span back with `write_mapped`, not only the runs the card changed (`RELAY=2`, `QUIET_BACK=1`).
   Effect: up to twice the copy-back bytes, and the pages are marked written, so the next refresh reads and compares them again with `COPY_CHANGED` and finds nothing. It also widens the window in which a title byte read at :7423 is written back stale.
   Fix: have `merge_piece` return a lane mask, as `diff_copy_direct` does, and write only the merged runs.

5. `G/host_card.rs:1113` (confirmed that they block; size plausible)
   The relay takes `QUEUE_ORDER`, waits for the send queue to drain (`wait_idle`, which also waits for jobs handed in during the wait), then calls `ExecuteCommandLists`. The submit thread holds the same lock in `card_before` (:409) across `heap_rounds.wait()` and `declared_writes` (`G/host.rs:4925-4970`).
   Effect: a landing can stall `card_before` for the send backlog (6-9 ms a frame over 26-34 jobs), and sync_heaps delays the relay fetch that releases the title's fence waits.
   Fix: needs care, because the lock keeps sends ordered before the fetch. Hand the fetch to `victory-send` as a FIFO job, and release the lock in `card_before` once `sent_as` is taken.

6. `G/host.rs:6062` (confirmed)
   `defer_gpu_write` pushes `gpu_ranges` and a `Step::GpuWrite` for every UAV on every bind (`G/draw.rs:2845`, `:7085`), with no duplicate check, and takes the global `SHADER_WRITTEN` mutex. `gpu_written` scans `gpu_ranges` linearly, duplicates included, and `shader_written` (:2779) walks `keys().any` while holding the global mutex.
   Effect: those checks run per raw indirect (`RAW_CHECK=2`, `INDIRECT_RAW=2`: `G/indirect/raw_check.rs:132`, `G/draw.rs:6363`, `:6589`) and per title copy (`G/list.rs:1059`), so they cost O(binds x UAVs) per check on six workers.
   Fix: skip a repeated (shadow, range) until the next title write, as `refreshed` already does, and keep `SHADER_WRITTEN` sorted by start. Check how skipped `add_gpu_write` steps interleave with `Refresh` steps before calling it identical.

7. `G/draw.rs:3401` (confirmed)
   `early_textures_plain` calls `early_pass_config()`, a `Derived`. `Derived::get` takes a process-wide mutex on every call (`third_party/victory/crates/victory-core/src/settings.rs:680`; its doc says to keep it off per-draw paths), before the `EARLY_FRAME == frame` check. It also opens an EarlyTextures span first.
   Effect: about 14k lock takes a frame at the dock across 5-6 title workers, almost all followed by an immediate return; compute returns at ~:3420 after the lock.
   Fix: test `EARLY_FRAME` and `compute` first, and give `Derived::get` a lock-free fast path. Output identical.

8. `G/draw.rs:2347` (confirmed)
   Each bind runs up to four `BindLap`s (:2347, :2382, :2433, :2486; on unless `BIND_SPLIT=0`) and at least one `hitch::span` (:2348; no switch), whose `credit()` updates shared `MICROS`/`CALLS`. Then come `ATTEMPTS`, `DRAWN` and `DRAWS`. Every title worker writes bank 2 (`G/hitch.rs:140-148`).
   Effect: 6-10 `Instant::now` calls and 8-12 relaxed RMWs on a few shared cache lines per bind: about 0.3 us on one thread, more with workers binding together, all for counter lines.
   Fix: per-thread counters folded in at the frame line, and one clock read per lap boundary. Output identical.

9. `G/draw.rs:5332` (confirmed)
   Every table bind does one or two `fetch_add`s on `TABLES: [AtomicU64; 9]` (:444): one per ready hit (:5322), two per miss (:5332-5333), two per made-new table (:5434-5435). Unconditional, and shared by all recording threads.
   Effect: thousands of contended RMWs a frame bouncing between the two CCDs, inside the 142-182 ms of table CPU.
   Fix: thread-local counts flushed per list. Output identical.

10. `G/table_defer.rs:188` (confirmed path; output changes)
    With `TABLE_DEFER` on (default) and 4 prepare threads, a texture slot whose staging was let go after upload passes `candidate()`. It then takes the global `HANDED` and prepare `QUEUE` mutexes (`G/texture/prepare.rs:374`, `:398`), and `look_urgent` queues a full re-stage and detile of a texture whose host copy is already complete.
    Effect: 3-4 global locks per such slot on title threads, a needless prepare job, and a null slot for a frame unless `TABLE_NULL_ONCE` keeps it.
    Fix: `VICTORY_PREPARE_PRUNE_SAFE>=1` (Live) already returns early through `reads_filled`. Judge it ABAB; the slot shows the filled copy instead of null.

11. `G/descriptor/host.rs:4491` (confirmed)
    For every texture slot read through a table, `G/draw.rs:5692` calls `let _ = self.mirror(index, handle, true)`. Its fast path runs `view_at` (brlock read side plus a `View` clone) and the result is thrown away.
    Effect: 15-30k extra lock round-trips and clones a frame on title workers, at 40-120 ns each.
    Fix: `VICTORY_MIRROR_KNOWN=1` (restart-only, off) does the same `made_too` check without the lookup. Output identical.

12. `G/descriptor/host.rs:4083` (confirmed)
    `keep_ref` locks the slot's `kept` mutex and clones the `ID3D12Resource` (interlocked AddRef) for every made-new dynamic slot. While a submission is in flight, which is most of the time, `retire` takes the global `retired()` lock and boxes the old resource (`G/host.rs:313-327`).
    Effect: 30-56k slots a frame at 190-300 ns each (the module's own bench at 8 threads).
    Fix: `VICTORY_KEEP_PER_LIST=1` (Live, off) holds one reference per distinct resource per list.

13. `G/list.rs:923` (plausible; output not proven identical)
    Every title `ResourceBarrier` call that names a non-aliasing buffer pushes a global UAV barrier, whatever its before and after states.
    Effect: read-to-read transitions (vertex or SRV to copy source or indirect argument) drain the card: the 0.60 ms of "title barrier groups", 840 a frame at the dock.
    Fix: only when the before state includes a write. That is safe only if the barrier is not also standing in for host writes into buffer copies earlier in the list, so check that no host write to that copy happened since the last global barrier.

14. `G/indirect.rs:1007` (plausible)
    `record_ahead_with` issues `Dispatch(1, 1, 1)` with four root parameter sets for each single indirect record. The shader is `[numthreads(64,1,1)]` and handles one record, so 1 of 64 lanes works.
    Effect: thousands of one-group dispatches a frame at the dock (about 5k mesh draws), the 0.51 ms of "prelude clamps ahead".
    Fix: a job table in upload scratch and one dispatch per group of jobs. This changes the shader key and is not byte-identical when the budget runs out (the CAS order changes).

15. `G/pacing.rs:305` (plausible)
    With `SEND_THREAD=1` and `PRESENT_BESIDE` unset, the inline present calls `send_thread::wait_idle()`. With `TILES_BATCH_SEND` off, that loops `while done < handed` (`G/host_send_thread.rs:164-181`), so it also waits for jobs handed in during the wait: card list recording (`CARD_RECORD_SEND`) and relay fetches.
    Fix: take a ticket at the call and wait for it. Output identical: everything handed in before Present still precedes it.

16. `G/watch/reservation.rs:277` (plausible)
    With `ASK_ONCE=1` and `WATCH_RESERVATION=1`, `run()` takes `JOURNAL.write()` and then calls GetWriteWatch once per group, one after another (:337). Refresh workers' `asked()`/`covered()` reads wait on the lock meanwhile.
    Effect: ask_once's 4-6 ms a frame is serial kernel time on the submit thread.
    Fix: `VICTORY_ASK_OUTSIDE` (Live, off; its doc measures a 4-5 ms a frame lock hold) moves the asking outside the lock. Spreading the calls over 2-4 threads would be a further switch.

17. `G/host_card.rs:896` (plausible)
    `relay_card_back` does `counted.insert`, builds `flagged_pieces` (a second HashSet, `G/host.rs:3323`), and runs `fetched.contains`, `last.insert` and `seen.insert` for every compared piece, all on std SipHash collections.
    Effect: around 16.5k pieces a frame times 4-5 operations, about 1.5-2 ms a frame, serial on the relay thread before any merge starts.
    Fix: read `differs` directly, use the existing fast hashers, and reuse the buffers across landings. Output identical.

18. `G/shadow.rs:7388` (plausible)
    For each fetched piece with dirty or sent ranges, `card_merge_relay` locks `card.dirty` and `card.sent`, filters both linearly and collects a Vec. There is a lock-free fast path only when both are empty.
    Effect: O(pieces x ranges) per landing, holding `card.dirty`, which the 16 refresh helpers take in `card_changed_runs`.
    Fix: one sorted snapshot of `sent` per landing and a binary search. Output identical.

19. `S/emit/halves.rs:298` (plausible, GPU)
    `raw_dwords` emits one `rawBufferLoad` with mask 1 for every dword (`S/emit/lower.rs:6282`, `:6344`; `S/emit/buffer.rs:255-259` per dword), so an `s_buffer_load_dwordx16` becomes 16 bounds-checked loads. The translator does not merge them. With `PORT_CBV=1` this covers every 16-byte-aligned table CBV.
    Fix: mask 0xF per 4 dwords, with 16-byte alignment when the offset allows. Not identical at a view's last partial 16 bytes, where D3D may zero the whole access, so put it behind a switch.

20. `S/emit/lower.rs:5119` (plausible, GPU)
    `quad_pick` always emits 4 `quadReadLaneAt`, 4 cmp and 4 select. With `QUAD_GUARD=1` a second pick runs for the active mask (`S/emit/dpp.rs:123`), so up to 8 reads and a ballot per console quad instruction.
    Effect: AUDIT section 9 counts 4-140 such sites per pixel program.
    Fix: key on the `quad_perm` control in the DPP decoder, where it is constant. Use QuadReadAcrossX/Y/Diagonal for 0xB1/0x4E/0x1B and one read for broadcasts. Should be identical; test helper-lane behaviour under `QUAD_HELPERS`.

21. `G/queue.rs:1477` (plausible, hitch)
    In `CopyPageMappingsBatchX` handling, kind-0 ranges are mapped one at a time (`op(at, source, len, false)`), even when the next range continues the same source. Kind 1 and 2 ranges are merged (:1479-1486).
    Effect: N contiguous pieces of one texture level pay N full calls, each with the page-table lock, `changing()` wait, hitch span, unmap, kernel maps and GPU-side notices. This feeds the 50-80 ms remap hitches while driving.
    Fix: merge contiguous kind-0 ranges. Output identical.

22. `third_party/victory/crates/victory-hle/src/modules/xmem.rs:2208` (plausible, hitch)
    `unmap()` sends `title_memory_remapped` for each old view, and `noted()` (:2093-2100) sends another for each new run over the same addresses. Each notice takes the guards lock exclusively plus several other mutexes.
    Effect: about two notices per view or run; `xmem/tell_joined.rs` measured them at 34-67 ms a second.
    Fix: `VICTORY_REMAP_TELL_JOINED` (Live, off) already sends one notice per call. Judge it ABAB.

23. `G/pipeline/make/compile_wait.rs:255` (plausible, hitch; output changes)
    With `PIPELINE_COMPILE_NO_WAIT=1`, `left()` returns None once a worker has taken the pipeline but before `compiling` is set (cache load, translation), so `cut()` grants the full remaining wait.
    Effect: a dispatch can still block its title thread for up to 200 ms a frame (`DEFAULT_WAIT_COMPUTE_MS`, `G/pipeline/make.rs:441`), and a draw up to 25 ms. This fits the 225-445 ms pipeline-wait hitches. The backlog-over-200 case is deliberate (:145-149).
    Fix: cap the wait at the grace in the world, except for scene inputs. A dispatch may drop for a frame.

24. `G/shadow.rs:3335` (plausible, hitch)
    Every `wide()` caller except the relay shares pool 0's FIFO, and a joining caller pops and runs any job, not only its own. That includes the submit thread, flush-beside and the title thread running `BUFFER_AHEAD`.
    Effect: when a heap pass of 4096 slots or more fires (world entry, new heaps), the submit thread's refresh join can wait behind, or run, buffer_ahead's `CreateCommittedResource` jobs (2.6-3.8 s of copy creation per its module doc).
    Fix: a per-caller queue, or a separate pool for title-thread users. Output identical.

25. `G/draw.rs:5660` (confirmed)
    `placed_texture` runs `texture_at` under the global `PLACED_TEXTURES` lock (`G/resource.rs:4146-4161`). It is called for the same slot at `G/table_defer.rs:155`, `G/draw.rs:5660` and `readable` (:7071), plus :5344 and :7044 on the ready path. `alias_of` runs twice (:5664, :7101), and :5738-5744 clones `textures` into a new Vec for every plain made-new table.
    Fix: resolve once per slot and pass it down, and use `mem::take` for the list. Output identical.

## Confirmed or plausible, left out of the top 25

**Descriptor tables and binds (G)**
- `G/descriptor/host.rs:3469-3479`: the per-heap `textures` mutex is taken on each texture slot's first table read of the frame. `VICTORY_QUEUE_MARKS=1` (Live, off) skips it. The claim that the heap pass holds it was refuted.
- `G/descriptor/host/view_memo.rs:569-595`: a double probe per hit (`get_mut` then `get`). `KEPT[0].fetch_add` is once per entry per list, not per hit, so it is small.
- `G/descriptor/host/view_cache.rs:374`: `make()` and `CopyDescriptorsSimple` run under the shard mutex (64 shards). The SipHash cost is negligible.
- `G/draw.rs:2601`: `list.keep(buffer)` for `SLOT_VIEW_ADDRESSES` on every bind (`HEAP_VIEW_ADDRESS=1`): QueryInterface/AddRef, a `deferred()` lock and a `kept` push each time.
- `G/draw.rs:2237`, `:2283`, `:2326`: the vertex-buffer, index-buffer and target caches are dropped whenever `list.changes` moves, including on state settles (`G/host.rs:5494`, `:5610`, `:5758`). A narrower key is only safe with a correct invalidation source; see round 3 #20, the same cache seen from the stale side.
- `G/draw.rs:2050-2060`: `USER_VIEW_BIAS` runs `shadow::find` and `GetGPUVirtualAddress` again per bind, though the slot already holds the shadow.
- `G/list.rs:978`: one `ResourceBarrier` call per render target and depth transition (low value).

**Heap-buffers pass (G)**
- `G/descriptor/host.rs:4509`: the heap's `made` mutex is held per slot across view creation. Batching 32-64 slots per lock would hold it longer for title workers, so it is not an improvement as proposed.
- `G/buffer_ahead.rs:69`: results are discarded and land in helper thread-local caches, so the serial loop repeats the table lookups (a few us per slot; the costly buffer creation is not repeated).
- `G/heap_pass_cap.rs:97-101`, `:117-120`: with more than 2048 index slots, table slots are never taken and the carry keeps growing, against the comment at :95. Harmless for output, since draws mirror table slots.

**Submit thread and relay (G)**
- `G/host_flush_beside.rs:79-93`: texture checks run before the refreshes are handed off. `VICTORY_FLUSH_FILLS_BESIDE` already moves the fills; both share wide pool 0.
- `G/host.rs:7159-7162`: fills, texture checks and refresh can be three separate helper joins per title step, each only above its own threshold.
- `G/watch.rs:1828` and `G/watch/gap_cost.rs:29`: one GetWriteWatch reset can cover 1 GiB. The repo's own model puts that at about 1 ms, part of but not the whole 2.7 ms faults.
- `G/windowup.rs:98` and `G/shadow.rs:7026`: transient-window uploads take a global `POOL` mutex per run, with an O(n) `retain` per insert. `G/host_card_rec.rs:314-317` issues one CopyBufferRegion per run, unjoined.
- `G/shadow.rs:6929`, `:6934`: two shared `COPY_CHANGED` counters per `copy()` call on 16 threads.
- `G/wc_skip.rs:176-179` via `G/host_card.rs:941`: `skip_back` locks `RESERVATIONS` per flagged piece, though its answer depends only on the range.

**Present (G)**
- `G/host.rs:3907-3923`: an extra `Signal` and a watcher wake per submission for the card-clock counter, always on. Under 0.1 ms a frame.
- `G/host.rs:8899`: the one-list present copy goes through the whole `submit()` path, including the sweep settle of item 1.
- `G/hold_frame.rs:446-447`: `HOLD_LAST_FRAME` copies the whole frame and scans it every lit frame, about 0.15-0.3 ms of GPU.
- Not verified, and already in AUDIT section 13: the smoothing hold (`G/pacing.rs:282-294`, default 0.9) sleeps on the submit thread, and the swap chain has no `SetMaximumFrameLatency` or waitable object.

**Our GPU passes (G)**
- `G/host.rs:5701-5718`: a written depth twin makes up to 7 one-barrier calls at list close; merging adjacent ones gives 4 at best.
- `G/host.rs:6313-6345` and `G/indirect/card_budget.rs:243-249`: the global `SLOTS_OF` mutex per budget lookup; about 0.1 ms a frame.
- `G/indirect.rs:381-397`: `learn()` locks `LEARNED` twice per single-record indirect call. Microseconds.

**Shader (S)**
- `S/emit/lower.rs:3527-3530`: `memory_smem` repeats the directory lookup and the fault store per 4 dwords. Hoisting needs a 64 KiB straddle check.
- `S/emit/lds_bounds.rs:35-46` with `S/emit/lower.rs:5572-5578`: each LDS dword gets its own bounds check and guarded block. A single check for a whole b128 is not identical at the LDS end.
- `S/emit/valu.rs:204-232`: `v_movrels`/`v_movreld` become cmp and select chains over the VGPRs above the operand; how often the title uses them is unknown.

**Hitches (G)**
- `G/texture.rs:2213-2238`: the `mapped` guard is held across the blake3 hash, detile and keep of an in-place refresh. Dropping it early needs a copy of the bytes first.
- `G/pipeline/translate_ahead.rs:166-167`: `DROP_DXIL_AHEAD=1` drops DXIL right after translating ahead, so the pipeline built next reloads it from disk. This is a memory trade-off, saving 585 MB.
- `G/pipeline/translate_ahead.rs:146-149`: ahead threads run below normal priority inside the shader's `OnceLock`, so a build that needs that shader can wait behind them.
- `G/texture.rs:2727-2764`: `QueryWorkingSetEx` is asked per 4 KiB page, under the remap guard.

## Earlier findings that run in the shipped configuration

Judged against the launcher, some earlier findings move:
- Round 4 #2 (`ds_write_b8`/`b16` tearing) does not happen in launched runs: the launcher sets `VICTORY_LDS_SUBWORD_CAS=1`. It still applies to the code default.
- These sit behind switches the launcher turns on, so they run in every launch:
  - round 4 #23 (`TEXTURE_BLOCK_THREAD` with `HEAP_POOL_TRIM`)
  - round 4 #25 (`HEAP_VIEW_ADDRESS`)
  - round 3 #14 and #15 (`REAL_OCCLUSION_QUERIES`)
  - round 3 #21 (`TEXTURE_HASH_BEHIND`)
  - round 3 #23 (`BUDGET_ON_CARD`)

## Refuted this round
- `G/descriptor/host.rs:5581`: `GetDesc` per buffer view returns a stored struct (tens of ns), far below the ~12 us per slot.
- `G/heap_pass.rs:567`: `by_entry` makes one Vec per entry name, not per slot, and `remove` runs when an entry is freed.
- `G/texture.rs:389-410`: alias copies are not made in every list; `alias_copy_due` skips unchanged sources. `VICTORY_ALIAS_SKIP` exists for the remaining case.
- `G/watch.rs:2149`: the Vec per GetWriteWatch call is not on the reservation path, which reuses `j.found`.
- `G/shadow.rs:7010`: transient-window copies are one per planned run, not one per 4 KiB.
- `G/pipeline/make/compile_wait.rs:145-149`: returning None above the backlog of 200 is deliberate and documented.
