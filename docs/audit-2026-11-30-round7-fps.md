# Codebase audit (high) of exp/next, round 7: everything that costs fps, 2026-11-30

Scope: anything that could raise fps, on `exp/next` at `84244c32` (`E:\Gta6\AnyXboxX-wt\next`): bugs, oversights, unjudged switches, measurement flaws and machine settings. Items in the earlier reports are left out:
- `docs/audit-2026-11-30.md`
- `docs/audit-2026-11-30-exp-next.md`
- `docs/audit-2026-11-30-round3.md`
- `docs/audit-2026-11-30-round4.md`
- `docs/audit-2026-11-30-round5-speed.md`
- `docs/audit-2026-11-30-round6-cpu.md`
- `docs/audit-2026-11-30-round7-native60.md` (the coordinator's native-60 round, written in parallel)

Also left out, as the levers in `AnyXboxX-coord/perfaudit/AUDIT.md` §21: staged prep, tables in place, table reuse, the heap pass off the title thread, `SEND_COALESCE`. Overlaps with native60 are noted per item: `ASK_SPANS_KEPT` is round 6, `TRANSLATE_OTHER_DIE` is native60 #11, and `STAGED_PREP` is native60 #5.

Paths starting with `G/` are under `third_party/victory/crates/victory-gpu/src/`, `H/` under `.../victory-hle/src/`, `S/` under `.../victory-shader/src/`, `C/` under `E:\Gta6\AnyXboxX-coord\`. Code on `exp/train` only is marked "(train)".

## Method

The same profile as round 6: every counter line of one settled dock second of `gpud_12.log` (13:47 UTC, `exp/train`, launcher tuned set plus `base.env`). 13.0 fps, 76.7 ms a frame. The card is 48% busy; for 38.7 ms of each frame nothing of ours is queued: 13.4 ms of that is behind our submit thread, the rest is the title not having submitted. So the frame is CPU-bound, and card-side savings give no fps until the CPU side shrinks.

15 finders covered threads, pacing, submission, bind path, diagnostics, device, build, memory, background work, shaders, GPU, watch design, untried switches, measurement and the launcher. 13 follow-ups looked for more. 6 verifiers then re-read every claim against the code, the gpud logs, the verdict files and the registry; their marks are below.

**Static only.** Nothing was edited, built or run in game. Every ms is an estimate from counter lines, verdict tables or arithmetic. Several profile counters (queries, texture looks) are totals since launch, not per frame; the rates below come from differences between log lines.

**Marks.** Confirmed: the code and, where it applies, the log were read and the claim holds. Plausible: the mechanism holds but the gain needs a measurement. Unverified: a finder's claim no verifier re-read. Every switch named as "off" was checked against `tools/lancer_victory.ps1` and `C/serve/base.env`.

**Measurement first.** Item 7 shows that a default ABAB cannot see changes under about 10%. Most items below are worth 0.5-2 ms (2-6% at 30 fps). Fix item 7 and item 19 before judging them, or many will be dropped as noise.

## Findings, by expected fps gain

1. `H/modules/placement.rs:12` (plausible; title workers; 5-15% of the frame)
   The title's affinity masks reach Windows unchanged. On this 9950X3D the SMT siblings are adjacent (0/1, 2/3, ...), so `0xff` is 4 physical cores, `0x1f00` 2.5 and `0x3fff` 7, all on CCD0. `gpud_3.log`: 8x `0xff`, 11x `0x1f00`, 1x `0x2000`, 8x `0x3fff`, 18x `0x0`, all `ok=1`. 8 workers on 4 cores get about 1.25 cores' worth each from SMT; spread over 8 cores they get about 1.6x the throughput.
   Fix: `VICTORY_TITLE_SPREAD` (new, default off), mapping each mask to even logical CPUs 0..14 inside CCD0. Output identical. First run one dock request with `TITLE_PATH=1`; no log has `TITLE_PATH` lines, so it is unknown whether the `0xff` threads are the busy ones.
   Related bug: mask `0x0` is stored as a pin (`G/title_threads.rs:234`, `map_or((0, 0))`; `:322-329` on train), which skews the "34 pinned" count and `CCD_SPLIT`'s choice. Placement logging stops after 96 lines (`:339-342` on train).

2. `G/frame.rs:156` (confirmed; pacing; +1 to +2.3 fps at the 30 cap)
   The flip clock gives back at most one missed tick: `(tick - 1, ZERO)` only when `tick > last + 1`. Ticks are absolute, so early frames never bank time, and a late frame's loss beyond one tick is never recovered. `VICTORY_PACE` is on by default (`:118-119`), and `PLAYING` is 33,333 us (`G/load_rate.rs:34`, `:209`) because `SIM_TARGET_FPS` is unset.
   Simulated, 20k gaussian frames:

   | Mean / sd (ms) | 1 tick (now) | 2 ticks | unlimited | unpaced |
   |---|---|---|---|---|
   | 30 / 10 | 29.6 | 29.95 | 30.0 | 33.3 |
   | 32 / 12 | 28.6 | 29.5 | 30.0 | 31.3 |
   | 34 / 15 | 27.1 | 28.3 | 29.4 | 29.4 |

   Fix: a Live `VICTORY_PACE_CATCHUP=<n>` (or a debt budget). Frames are identical; at most n frames go back to back. `G/pacing.rs:270-277` (the in-game cap) has the same shape.

3. `G/watch/page_ask.rs:16` (unverified gain; title workers, every write fault; up to 5-9 ms of title CPU)
   `VICTORY_PAGE_ASK=1` is recorded as a keep in `C/feedcard/ready.md:392` ("title threads' fault time 12.8 -> ~3 ms a frame") but defaults to `0` (`victory-core/src/settings/table.rs:344`) and is in neither the launcher nor `base.env`. Without it, a fault on a block another thread opened runs `VirtualQuery` over the whole region, holding the address space, instead of one `QueryWorkingSetEx`.
   Fix: one Live ABAB, then the launcher. Output identical.

4. `G/queue.rs:759` (plausible; submit thread; up to 4-7 ms of submit work)
   Merging treats a value wait as met only through `wait.met()`, a memory read. A wait that a queued flight's bottom-of-pipe write already meets (`G/host_late.rs:188`, `late_met`, used only by `release_held` at `queue.rs:565-578`) stops the merge. gpud logs average 12.8 such waits a frame (17.9-19.3 in the newest). Each extra host submission costs about 0.19 ms on the send thread plus part of the 0.66 ms prep.
   Fix: `VICTORY_MERGE_LATE_MET` (new). Not identical: inside one `ExecuteCommandLists` a later list can start before an earlier list's bottom-of-pipe write lands, so the merge needs a barrier at that point. Judge alone.
   Note: native60's "refuted" list says wider merging adds latency because the submit queue is usually empty. That argument is about taking along more title submissions; this item is about the fixed cost per host submission. The ABAB decides.

5. `G/draw.rs:5337` (plausible; title bind threads; 3-7 ms wall if the sharing exists)
   Tables are made once per stage, not once per bind: `made.clear()` runs per stage (`:5154`) and the key is `(0, n, hash)` with `n` per stage, so a vertex stage with a smaller `n` misses the pixel stage's table. 19.8k tables made a frame against about 7.7k binds (2.6 per bind), at 5-7 us each.
   Fix: first a counter of same-table pairs per bind. Reuse is identical only when the smaller stage takes a prefix of the larger table under the same root parameter; behind a switch. Related to native60 #2 (tables made per frame).

6. `G/host_refresh_runs.rs:29` (unverified; submit thread, every flush; 1-2 ms of batch_flush)
   `VICTORY_REFRESH_RUNS=256` won its ABAB (`C/submitpipe/ready.md:142-143`: 11.2 -> 13.7 fps, batch_flush 8.83 -> 7.52 ms; the second pair neutral) and is default 0 and not launched. That also leaves the shipped `VICTORY_ASK_RUNS=1` (`G/host_ask.rs:25`) inert, since it acts only with `REFRESH_RUNS`.
   Fix: judge `REFRESH_RUNS=256 ASK_RUNS=1` as one pair with 8 segments. Risk: stale textures. Native60 #4 mentions the switch as a weak KEEP; this item is that it never shipped.

7. `tools/dev_abab.py:22` (confirmed; every verdict)
   ABAB defaults to 4 segments of 20 s and calls a result "within spread" from `max - min` per side; `paired_verdict` (`tools/dev_verdict.py:306-317`) is never called. In 54 finished results with 4+ segments, same-value segments differ by a median 10.7% (p75 19%), and 48 printed "within spread". Each side averages 2 segments, about 7.6% error: changes under about 3 fps at 30 fps cannot be seen.
   Fix: route abab through the paired test and default to 8 segments (about 5.4% error).

8. `H/modules/xmem.rs:2033` (unverified; mapping threads; 1.3-1.9 ms a frame)
   Each map splits a placeholder before it maps the view, about 8,481 maps a second, one kernel round trip each.
   Fix: `VICTORY_PLACEHOLDER_PRESPLIT` (new): split the reservation once up front. Identical if every map lands on a pre-split boundary.

9. `G/watch.rs:1293` (plausible; refresh helpers; 0.5-1 ms of prep)
   With `PLACEHOLDER_SKIP` off and `HOLES_ONCE`, `GUARD_HOLE_MARKS`, `GUARD_HOLES_KEPT` unset, every placeholder hole calls `uncommitted_end` -> `VirtualQuery` at each pre-check (`:3675-3700`): 9,067 calls, 18.12 ms busy over 17 threads (`C/feedcard/ready.md:115`). It was only judged inside a 7-switch bundle (`C/train/b5/batch5.md:1458`, `:1518`).
   Fix: a Live ABAB alone. Identical if every map is reported; the risk is a map reported late (`tell_joined`, `unmap_later`, `empty_notice::skip`), which leaves stale geometry. `default_placeholder_redetects_silent_map...` (`:7884`) tests exactly that.

10. `G/cores.rs:419` (confirmed; refresh helpers; 0 as shipped)
    `ask()` returns early when `fast` is empty, and `fast` is empty because `VICTORY_CACHE_CORES` is off (`fast_sets`, `:219-221`). So the shipped `VICTORY_HELPERS_ANY_CORE=1` does nothing: log `our threads' processors (VICTORY_CACHE_CORES) fast=0 of=32 by_cache=false threads=0`. The launcher (`tools/lancer_victory.ps1:459`) credits it with "fps 17.5 -> 22.4", so that gain came from something else or from noise.
    Fix: correct the comment, and judge `CACHE_CORES=1` with and without `HELPERS_ANY_CORE`.

11. `G/draw.rs:3735` (plausible; one title worker; 1-2 ms)
    Index-picked textures are re-looked on the title thread every 4 ms (`HEAP_RECHECK` on, `TEXTURE_RECHECK_MS=4`, `G/descriptor/host.rs:6452-6454`). Each look zero-fills 48 KiB (`G/texture.rs:2600`), makes 12 `copy_mapped` calls and hashes (`fingerprint_ranges`, `:2587`). About 120 looks a frame from log differences, 5.8 MB copied, for 9 changes in a whole run. `rechecks_due` (`G/descriptor/host.rs:1316-1326`) sorts 5.7k entries under the lock: minor.
    Fix: try `TEXTURE_RECHECK_MS` 8 and 16 (Live). Not identical: late writes show later.

12. `G/host_card_batch.rs:20` (unverified; relay; 1-2 ms)
    `VICTORY_CARD_BATCH=1` (Live, off) batches the landing's card round trips (`C/feedcard/ready.md:188`). Relay is about 14 ms a frame; 20-40 round trips of about 50 us saved is 1-2 ms. Never judged. Output identical.

13. `G/cold_skip.rs:42` (unverified; clean checks; 1-2 ms)
    `VICTORY_COLD_SKIP` (ported from Peppa, 21.7 fps there) is off and has no ON/OFF numbers here. Clean checks run about 8,100 a frame at 2.3 ms busy; skipping 2 MiB chunks with no write mark could cut most of it. It turns `CLEAN_LOCKFREE` off, so judge it against that. Output identical.

14. `G/descriptor/host/view_cache.rs:80` (unverified; bind threads; about 4 ms busy)
    `VICTORY_VIEW_CACHE_WIDE=1` (Live, off) grows each shard's ring from 65k to 524k views, so views are not made again every few frames. Part Y recorded 8,639 views made at 42.7 ms busy. Costs 16 MB of non-visible descriptors. `TABLE_VIEW_CACHE` is on. Never judged.

15. `G/descriptor/views_once.rs:18` (unverified; 6-8 recording threads; 1.2-4 ms busy)
    `VICTORY_TABLE_VIEWS_ONCE=1` (restart) stops each slot's `descriptor::view` from taking the shared lock's read side (an interlocked write on one line) for 30-56k slots a frame. Its only judgment was the b5 bundle whose ON arm alone had `TABLE_PROF` on. Output identical.

16. `G/queue.rs:533` (confirmed mechanism; whoever wins the lock; unknown)
    Whoever wins `RELEASING.try_lock` runs `execute_late` itself (`:653`); `RELEASER` is checked only on `WouldBlock` (`:540`). Title threads (`G/fence.rs:199` `wait_until`, `:206` `signal`) and `victory-late-wait` (`G/host_late.rs:417`, `:436`) can win, so a title worker can do submit prep on its own critical path.
    Fix: count who releases first. Then, behind a switch, `wake_releaser()` and return when the caller is not `RELEASER`. Ordering stays with the same lock.

17. `G/watch/look_skip.rs:34` (unverified; submit thread; part of ask_once's 5.5 ms)
    `VICTORY_LOOK_SKIP=1` had one ABAB, 13.7 -> 15.2 fps (`C/watchcut/ready.md:157`), called "within spread" under item 7's noise and left off. Run it again with 8 segments and the paired test. Output identical.

18. `victory-loader/src/frame_rate.rs:25` (plausible; pacing)
    The title's own limiter at `+0x120530` (`Sleep(2)`, then a pause spin, gated by the byte at `+0x7453ec9`) is documented, but nothing reads the flag in the world. `sim_target.rs:12-15` only changes the rate it reads. If the flag is up, the limiter measures from the last frame and compounds item 2's loss (about 1.5 fps at sd 12).
    Fix: read the flag in game first (`sim_watch`). Then a byte-checked patch behind a new switch.

19. `tools/dev_gpud.py:608` (confirmed; every restart-switch verdict)
    `Group.of` merges every request with the same restart key (`group_key`, `:185-191`) into one launch, so OFF and ON of a restart or shader-key switch get one launch each, and an ON shader-key arm pays translation inside its measured window. `session_fps` is the median of the second half of one launch (`tools/dev.py:775-776`).
    Fix: at least 2 interleaved launches per arm, and drop or prewarm the first ON launch.

20. `G/ccd_place.rs:437` (plausible; submit thread; 0-2 ms)
    `victory-submit` is raised to HIGHEST only under `VICTORY_CCD_PLACE` (off). Every `victory-*` thread sits at ABOVE_NORMAL (`G/priority.rs:178-195`, `HELPER_PRIORITY=1`) beside 7 title threads at priority 15, and there is no `AvSetMmThreadCharacteristics` anywhere. When CCD0's 16 logical CPUs are oversubscribed, the submit thread (30.8 ms of prep) waits.
    Fix: judge submit at HIGHEST, or MMCSS "Games", alone. Output identical.

21. `G/shadow.rs:1281` (plausible; prep copies; 0.5-2 ms)
    `VICTORY_WINDOW_REBAR=1` (restart, off) keeps windows outside buffers as one ReBAR copy, removing the copy-queue upload. The profile sends up 29.9 MB a frame in 23,797 ranges, inside 13.6 ms of copy prep. It is named in switch inventories only (`C/hotswap/ready.md:668`, `C/memcut/ready.md:118`); no ABAB.
    Not identical: CPU writes can land while the card reads the same bytes, with no double buffer. Session request alone; watch `REBAR[6]`.

22. `G/host.rs:8957` (unverified; present path; 1.3 ms once a second)
    Once a second `Meter::frame` formats about 95 counter lines while the presenter lock is held. `gpud_4` shows the burst at 20:27:09.2872-.2885. It is a once-a-second hitch and a skew on every second-boundary frame.
    Fix: format off the lock or on the logger thread. A `VICTORY_COUNTERS=0` switch would let ABABs run without counters at all.

23. `G/descriptor/host/view_cache.rs:115` (plausible; bind threads; 0.3-0.8 ms wall)
    `COUNTS` is a 5x u64 atomic array on one cache line, and `view_memo.rs:115` has another. About 61k view events a frame bump it (buffer views bump two counters), about 90k RMWs across both CCDs: 2-5 ms summed.
    Fix: thread-local counts summed at the frame line. Output identical.

24. `G/host.rs:9177` (plausible; bind and upload threads; 0.3-2 ms summed)
    `room()` goes to `video_memory()`, two uncached `QueryVideoMemoryInfo` calls. Callers: `G/resource.rs:3680` (`uploaded`), `:3694` (`ahead`), `G/descriptor/host/heap_remap/commit.rs:63` (`copy_allowed`, per packed view without a host copy). The system is asked only above 2 GB filled, and it is above that.
    Fix: those callers use `room_lately()` (`G/resource.rs:2288`, a 100 ms cache), behind a switch: room decisions may lag 100 ms.

25. `G/watch/reservation/hot.rs:26` (unverified; submit thread; about 0.4 ms)
    `VICTORY_HOT_SKIP=1`'s only run was the b5 operator error (`C/train/b5/batch5.md:449`: 12 s segments, `delta=-` for every arm). Groups written whole twice in a row (skinning and constant rings) keep paying `GetWriteWatch`. It copies more, never less, so output is identical. Live ABAB alone.

26. `G/shadow_run_lean.rs:31` (unverified; refresh helpers; 0.3-1 ms busy each)
    `VICTORY_STALE_RUN_LEAN=1` and `VICTORY_STALE_DIFF_WIDE=1` (`G/host_diff_wide.rs:18`) act with switches that are on (`WATCH_4K`/`DIRTY_4K`, `COPY_CHANGED`), are off, and have no verdict. Evidence: "runs copied one by one down about 30% (from ~1045)" and "expect 0.3-1 ms of busy time" (`C/feedcard/ready.md:229`, `:253`). Output identical. Two separate Live ABABs.

27. `G/shadow_pending_shared.rs:26` (unverified; wide-flush chunks; 0.2-0.6 ms)
    `VICTORY_PENDING_SHARED=1`, the sibling of the KEEP `COPIED_SHARED=1` (bench 7.2x busy, 4.1x wall; `C/feedcard/ready.md:129`), was only judged inside the noisy 7-switch `04_cc` bundle. Output identical.

28. `G/host.rs:4855` (unverified; submit thread; 0.1-0.5 ms)
    After a stale settle, `ask_once` runs again over every range of the submission, including ranges the settled flights never wrote.
    Fix: ask only the busy ranges `stale_under_flights` found, behind a switch. Identical if that set covers every page the flights could have written.

29. `tools/dev_serve.py:463` (plausible; every verdict)
    Segments record a `draws` median but no count of draws dropped without a host pipeline, so arms are never compared on what they skipped. With `PIPELINE_COMPILE_NO_WAIT=1`, an ON arm that drops more draws renders less and can win on fps: a false KEEP with a visual hole.
    Fix: grep the drop line per segment and refuse KEEP when B drops more than A.

30. `G/host.rs:942` (plausible; driver; first-minute hitches)
    The launcher ships `VICTORY_D3D12_BACKGROUND=0` (driver background shader work off; `gpud_10`: `ok=true`). It has never been A/B'd (`C/modmenu/launcher_audit.md:38`). Another fork (Vicky-RT) kept it on because hair washed out with it off. Expected effect: first-minute hitches; steady state about 0. `BG_PROC_FALLBACK=1` takes priority over it.
    Fix: a quiet pair, `=1` against the launcher.

31. `G/shadow.rs:8497` (plausible; window finds; 0.2-2 ms summed)
    `asked` `fetch_min`/`fetch_max` and `unsized_asks` (also `:8527-8532`) are read only under `cfg(diagnostics)` (`:4959`, `:4987`) but run on every find in release. `used.store(moment())` on the same line still dirties it.
    Fix: gate the RMWs on diagnostics and store `used` only when it changes. Output identical.

32. `G/priority.rs:261` (unverified; streaming hitches)
    `VICTORY_STREAM_PRIORITY=1` is off, so the streaming thread runs below normal while it holds the address-space lock, and title fault threads wait behind it. `VICTORY_TITLE_BOOST` (train) is off too, while the title disables boost itself (`SetProcessPriorityBoost disable=1`).
    Fix: judge each alone, with p99 and over-100 ms counts.

## Everything else, by area

**Threads and machine**
- Game Mode (machine setting): GameConfigStore has one victory entry, `C/serve/bin/cpuhot-52a5ed9c49c1/target/release/victory.exe`. Builds gpud launches from other paths are not treated as games.
- amd3dvcache (machine setting): `DefaultType=0`; the only rule is `EndsWith League of Legends.exe`. Add a `victory.exe` rule. 0-3%, needs an ABAB.
- EcoQoS: `H/runtime.rs:197-200` sets only `IGNORE_TIMER_RESOLUTION`. Adding `EXECUTION_SPEED` with state 0 is harmless; it gains only when the window loses focus.
- `WIDE_THREADS=16` puts 24 threads at priority 1. ABAB 16/12/8.
- `pin_background` (`G/topology.rs:150-152`) sets no priority for bake x8, prepare x4 or heap pass x4.
- The reaper costs about 1.9 ms a frame at normal priority.
- No per-CCD busy line.
- `H/modules/xmem/lock_runs.rs:95-103` spins with `yield_now` up to 200 us; `H/modules/xmem/unmap_later.rs:217-219` retries with 100 us sleeps; `H/modules/dstorage.rs:1679-1691` polls with 2 ms sleeps (cold path).
- `CCD_SPLIT=1` (after `TRANSLATE_OTHER_DIE`, native60 #11): written to fix why `CCD_PLACE` lost. Never judged. Verify the topology split is detected on the 9950X3D.
- 32 DirectStorage workers (`ccd_place.rs:427-432` falls back to `available_parallelism()`): no cost in a settled frame; `VICTORY_DSTORAGE_WORKERS=8` may help streaming hitches while driving.

**Pacing**
- 47 `Sleep(1)` call sites in the title; `timeBeginPeriod(1)` is set (`H/runtime.rs:210`). Ideas: a Sleep shim and 0.5 ms timer resolution.
- `Sleep(33)` poll loops at `+0x21b70a0` and others: loading and transitions only.
- `G/fence.rs:139-143`: a blocking fence wait times out after 250 ms and returns `E_NOTIMPL`.
- The "frame waits per frame" and "fence events per frame" lines (`G/watch.rs:2406-2413`) are absent from current logs.
- Nothing measures the title's `WaitForSingleObject` time (14 call sites) or time inside `Present` (`G/pacing.rs:311`).
- The `WINDOW_STATE` lock is held across the sleeps and `Present` (`G/pacing.rs:256-311`).
- `fence::set` locks even with no waiters, about 2 us.

**Submission**
- `queue.rs:760` also stops merging at every `Held::Signal`: 1-2 ms, unverified.
- Merge stop reasons are not counted (`G/merge_runs.rs:110`).
- The send thread has no laps (186 us a job; `G/host_send_thread.rs:312-333`).
- `G/host.rs:3527` `joinable` refuses on `Step::Run`.
- `G/host.rs:5048-5066`: held groups wait for the card one group at a time.
- Issue the kept-piece fetch at send time (`G/host_card.rs:1057-1078`); overlaps round 6's `CARD_FETCH_INFLIGHT`.
- Judge `COMPARE_APART=1` together with `CARD_SKIP_COMPARE`.
- `FLUSH_HELP=1` (train, `G/wide_help.rs`): one more worker on the flush, 0.8-1.4 ms of prep. Never judged.
- `REFRESH_SKIP=1` (`G/refresh_skip.rs`) and `PARTIAL_CLEAN=1` (`G/shadow_partial_clean.rs`): parts of 40-50 ms of helper busy time. Judge alone, then together.
- `DECLARED_ONCE=1` (`G/host_declared_once.rs`): 0.1-0.3 ms in card_before.
- `CARD_DECL_JOIN=1` (`G/card_prof.rs:24`): 0.1-0.2 ms, and joins the duplicate 174 MB declarations before the compare.

**Bind path**
- `G/draw/camera_tap.rs:130-131`: `info(stage)` takes the global `INFOS` mutex per stage. Only with `-FrameGen` or `TRAINER_CAMERA=1`, so not under gpud. 0.1-0.2 ms wall. Cache it per shader.
- `G/tex_check.rs:108`: the parallel path runs for every batch of 2+, waking about 7 helpers. Run serially below about 16 textures: 0.1-0.3 ms.
- `record_targets` locks before its compare (`G/draw.rs:1744-1757`).
- A List6 cast per mesh dispatch (`G/draw.rs:4957`).
- Direct non-view entries take `made` (`G/draw.rs:5113-5125`).
- A `targets_ready` miss calls `host_copy` first (`G/draw.rs:2363-2369`).
- `IASetVertexBuffers` re-sends from slot 0 (`G/draw.rs:2305-2309`).
- A Vec on every heap change (`G/draw.rs:1610-1629`).
- `NULL_COPY=1` (`G/descriptor/host/null_copy.rs`) and `UAV_CLEAR_REUSE=1` (`G/list/uav_clear.rs:79`): 0.1-0.5 ms each, never judged.
- `BIND_FAST_HASH=1` (restart): about 4.5 ms of all-thread time, under 0.5 ms wall; only judged in the b5 bundle with `TABLE_PROF` on one arm.
- Profile conflict: one finder reads `VICTORY_BIND_SPLIT=0: not timed`, another says the laps run by default. Settle it before trusting bind numbers.

**Diagnostics overhead**
- No single switch turns counters off. Proposed: `VICTORY_COUNTERS=0`.
- `PREPARING` timer per range (`G/host.rs:7046-7053`).
- `DIRTY4K`/`COPY_4K` (`G/watch.rs:1577-1582`, `1794-1795`).
- `G/hitch.rs:188-193` checks; `HITCH_MS=0` does not skip the spans.
- ANSI colours in file logs (`logging.rs:25-42`).
- `DSP_CONVOLVE=1` also turns on the DSP audit (`H/modules/dsp/audit.rs:8-14`; launcher `DSP_CONVOLVE`).
- The convolver uses a complex FFT (`H/modules/dsp/convolve.rs:47-73`): about 3.9% of a core on the audio thread. A real FFT halves it.

**Device and build**
- The relay fetch queue has default priority (`G/host_card.rs:735-739`).
- `ROOT_SRV_DIRECT=1` is worth judging; output not identical.
- 1,364 command allocators alive.
- Debug layer and DRED are clean in the shipped configuration.
- Driver power setting: try "Prefer maximum performance".
- No PGO. A training build needs `__llvm_profile_write_file`, because gpud terminates the process.
- No `RUSTFLAGS` or `target-cpu` anywhere; `x86-64-v3` measured +0.6% in another fork. Release uses `debug="line-tables-only"` and defaults otherwise. `release-lto` was inconclusive in b5 part D.
- mimalloc (confirmed): `libmimalloc-sys` 0.1.49 builds v3 (3.3.2), `purge_delay` 1000 ms and `purge_decommits` 1 (`c_src/mimalloc/v3/src/options.c:127`, `:140`). The "v2, 10 ms" reading came from the unused v2 tree. Nothing sets any `mi_option` or `MIMALLOC_*`. Try `MIMALLOC_PURGE_DELAY` values in an ABAB.

**Memory**
- `WORKING_SET_FLOOR=auto` is not in the tuned set. Builds keep normal memory priority (`tools/dev_throttle.py:198`, `:794`).
- `PageFaultCount` is fetched but never printed (`G/ramline.rs:331`, `377`).
- The ramline walk runs every 30 s (`G/ramline.rs:159-205`).
- Re-judge `ASK_QUIET_SKIP=16` with `ASK_QUIET_EVERY=4` alone.
- `LOW_PRIVATE_WATCH` (train, restart): its three requests were dropped as stale without running. Upstream measured `VirtualProtect` 56.8 -> 7.6 ms a frame there (15.9 -> 16.9 fps). +0.5-1 fps here if our guard faults land in its 185 MiB range.
- Guard faults are not split by memory class (view, descriptor heap, ring, private). Add a diagnostics counter per kind next to the fault counter in `G/watch.rs`.
- `Tracked::take` takes a mutex and a hash lookup per page (`G/watch.rs:3133-3146`): 0.05-0.2 ms.
- `stale_under_writes` builds a Vec per call (`G/shadow.rs:5960-5965`, `6013`): 0.05-0.1 ms.
- `ours_before` returns `None` for ranges over 160 KiB (`G/watch.rs:2613-2615`), so a large landing skips the journal note. It matters only with `QUIET_BACK_WATCHED=1`, but it blocks that switch from being judged.

**Background work**
- `TEXTURE_HASH_EVERY=8` found 2 changes in 11 logs. Try `HASH_SAMPLED=64`, `TEXTURE_HASH_BACKOFF` 16 -> 64, `BACKOFF_AFTER` 4 -> 2.
- `G/resource.rs:2807` `try_evict` locks before its `long_ago` check; the longest sweep was 17.4 ms.
- `run_other` waits 0.72 ms for all pending texture checks.
- About 0.4 of 1.8 prepared textures are never taken (`G/texture/prepare.rs:855`).
- `STAGE_POOL_MB` 256 pooled 1,725 against 7,249 made; try 512.
- `STREAM_AHEAD=1` (restart, `G/texture/stream_ahead.rs:50`): less pop-in while driving. Never judged.

**Shaders** (card time; no fps while CPU-bound)
- `S/emit/lower.rs:4368-4471`: `exchange_halves` puts two barriers on every exchange.
- `S/emit/lower.rs:4865-4891`: an if-block per guarded memory op.
- `S/emit/lower.rs:3832-3846`: `v_max`/`v_min` signed-zero handling costs 7 ops; a constant-operand shortcut would skip it.
- `S/emit/lower.rs:8394-8400`: render-target writes check NaN twice.
- `S/emit/lower.rs:2403-2413`: a loop counter on every loop.
- `S/emit/lower.rs:7007-7015`: a `fault_note` handle per use.
- No float constant folding.
- `S/buffer.rs:485`: `nan_guard` ignores `NAN_SCRUB`; fixing it is not identical.
- `S/emit/bitcode/opt.rs:221`: read-only loads are not reused across blocks. Under 0.1 ms; the driver probably CSEs them.
- `SELECT_ARMS=1` worth judging. `FILTER_3D`'s cost has never been measured. No per-shader instruction-count log.
- `NARROW_BARRIER` (train, shader key): +3.1 fps inside a 5 fps spread, inconclusive. Judge alone.
- `AHEAD_BATCH=1` (0.72 ms card) and `BUFFER_BARRIER_SKIP=count` then `=1` (0.91 ms card; `C/gpuwaste/ready.md:100-101`). The barrier skip carries a face risk: judge it alone at the house with Jason's face in the PNG.
- `GPU_RO_NO_BACK=1` (train, restart): "frame -0.76 ms" claimed; only the `=check` arm ever ran. Flicker risk.

**GPU and watch design**
- One DIRECT queue only (`G/host.rs:978`, `G/queue.rs:838-857`). A port diff exists: `C/portscout/dev/r14_ecosystem/diffs/macos_6abf20b1_async_compute_queue.diff`. No gain until GPU-bound, and cross-queue waits must become real fences (depth-before-lighting risk).
- The stride table (8 MiB), view addresses (16 MiB) and buffer ranges live in UPLOAD heaps (`G/descriptor/host.rs:2098-2109`). Under 0.1 ms of card time.
- `GPU_COST` books our passes (ambient, `hdr_scrub.rs:334`, `hold_frame.rs`, `skin_fill.rs:420`) to the title. Accounting only.
- Fuse the ambient mean, geo and expose passes (`G/ambient.rs:1522-1552`).
- `G/draw.rs:6432`: 5,836 records fell back to the clamp because `raw_check` does not accept `shader_written`; the `WHY` counters (`G/indirect.rs:369-374`) are never printed.
- `HDR_STANDIN=10` doubles the HDR targets; try 26.
- Render scale is not the lever (upscale60: 28 / 25.4 / 27.4 ms card busy).
- The 174 MB heap is declared written whole: 42,938 pieces compared a frame, about 2.5 ms of card time. `LAZY_COMPARE` and shader page marks were never ported. Overlaps `AUDIT.md` item 6.
- A "static" class for write-watched memory (`G/watch/reservation.rs:349`).
- Copy from title memory opened in place; `INPLACE` skips the big carded buffers (`G/shadow.rs:8153`, `inplace.rs:174-176`).

**Switches whose verdicts need redoing**
- Shipped ON on weak evidence: `HEAP_NET_SPREAD=1` (launcher `:421`, only paired result -0.2% fps, kept for hitches from one box); `GUARD_4K=1` (launcher `:371`, promoted on "neutral"; now adds per-4K `VirtualProtect` work).
- Bases moved since they were judged: `HEAP_SYNC_4K`, `GUARD_4K_JOIN`, `FLUSH_SMALL_ALONE`.
- Inert pair: `STAGED_STALE=1` acts only with `STAGED_PREP` (native60 #5 asks to judge `STAGED_PREP`; add the pair as an arm).
- Fixes for round 5/6 findings that need a confirming ABAB and promotion: `HEAP_SYNC_LEFT_MEMO`, `HEAP_PASS_SPREAD=2` with `HEAP_SPAN_COUNTS` (heappass calls both KEEP candidates), `HEAP_CAP_ORDERED`, `PRESENT_TICKET`, `FETCH_TICKET`.
- base.env KEEPs missing from the launcher: on exp/next `PRIORITY_LIVE`, `SHADOW_FAST`, `KEEP_PER_LIST`, `ASK_OUTSIDE`; train only `CLOSE_DROP`, `HEAP_MADE_STRIPES`, `HEAP_PASS_THREADS`, `HOT_SWITCHES`, `HOT_SHADERS`, `DROP_SPLIT`. This affects your own launches only; gpud already runs them.
- Never judged alone: `FRESH_OPEN`, `SCOPED_FLUSH`, `WAVE_COLLAPSE`+`MEET_PRUNE`, `LDS_INIT_HOIST`, `MESH_ALLOC_COUNTS`, `KEEP_AHEAD`, `FAULT_UNLOCKED` (needs `GUARD_4K_KEEP=0`).

**Measurement tooling**
- First segment unsettled with `settle=none` (-12.2%, n=4; streaming and same_spot are +1.7% and +1.9%). Add a discarded warm-up segment or use ABBA.
- Builds run beside measurements (`tools/dev.py:1459-1462`); `VICTORY_MACHINE_LOAD` is not in base.env and abab never reads load lines. Set it and mark segments over `NOISY_OTHERS_CORES`.
- Windows are accepted by read time, not log time (`tools/dev_serve.py:718-720`). Under 5% leakage.
- Absolute floors (`tools/dev_verdict.py:45-51`): 4 fps is 13% at 30 fps and 6.7% at 60. Use percentages.
- One-window segments count equally (`tools/dev_abab.py:154`, `MIN_SEGMENT_S` at `:26`); p99 is the single worst window (`tools/dev_serve.py:459`); over100 is a raw count (`tools/dev_abab.py:158`).
- Unsettled runs are still judged. The live floor is 2 fps (`tools/dev_verdict.py:48`). The 30 cap hides wins. Launch age is not recorded.
- Partly-Live switches: `HELPER_PRIORITY` and `DSTORAGE_PRIORITY` apply only to new threads; `CARD_SYNC_UPLOAD` is fixed at launch.
- Clock and weather drift between segments (`tools/dev_serve.py:97`, `BASE_SCRIPT="where@1"`); gpud nudges every 10 s (`tools/dev_gpud.py:1104`).
- Verdict files say INCONCLUSIVE when no segment applied (`GUARD_HOLES_KEPT`, `GUARD_PUBLISH_TRY`+`GUARD_NOTE_ONCE`) or every arm was noisy (b7 `BOUNDED_LOOP_ELIDE`, `MASK_PHI_SAME`). They should say INVALID so the switch is not read as judged.

## Refuted this round
- Card windows to 4096 (`tools/lancer_victory.ps1:256`): already measured, 23.1 -> 11.5 fps (`C/gpufast/ready.md:60`). The ram line's "windows outside buffers" counts host copies, not PCIe traffic.
- 32 DirectStorage workers: below normal, streaming only; no cost in a settled frame.
- `PRELUDE_SEND` causing card idle: the prelude is handed over inside the beside window; 0.09 ms of recording per flush fits in 0.26 ms of refresh wait.
- Serial sync and compare recording on `victory-send`: at most 0.5-0.8 ms on a thread that is 11.7 of 33 ms busy and waited on for 0.08 ms.
- `late_signal` behind every queue's flights: one host queue finishes in order anyway; 1.2-2.0 signals a frame, at most 0.3 ms of fence latency each.
- `WakeByAddressAll` on every fence set: about 0.1 us with no waiter.
- Query mutex and clones (`G/query_real.rs:154-201`): the counters are lifetime totals; the real rate is 3-4 Begin/End pairs a frame.
- `committed()` per page in the placed-view sweep: one call covers 128 slots, about 10 us per 50 ms.
- `tex_check` fan-out at the claimed size: the whole check is about 1 ms; 0.1-0.3 ms is the most to save.
- `twin_use` bumping `list.changes`: round 5 already has the cache drops, the bump only fires for depth+UAV textures with a twin, and it is needed.
- Wave64 exchange through LDS: `EXCHANGE_PAIRS=1` was dropped at -8.7 fps (`C/train/b4/dev/train_b4c/verdict.md:18`); `LDS_PRIVATE` changes 0 of 25,751 shaders.
- Redundant `and 0xFFFF` in packed16: the driver compiler folds it.
- `CALL_NS=7000` refit (`G/watch/reservation/gap_cost.rs:17`): the data do not give a clean fit, and the most to save is under 0.1 ms.

## Numbers worth adding to the counter lines
- **Title thread time by mask:** `TITLE_PATH=1` in a dock request, for item 1.
- **Same-table pairs per bind**, for item 5.
- **Who released:** releases by `RELEASER` against other lock winners, for item 16.
- **Merge stop reasons**, including waits `late_met` would pass, for item 4.
- **Dropped draws per segment** in abab results, for item 29.
- **Title waits:** `WaitForSingleObject` time and time inside `Present`.
- **Per-CCD busy**, and the `PageFaultCount` already fetched.
