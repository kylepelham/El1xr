# CPU audit, round 7: what native 60 fps needs (2026-11-30)

Goal: 60 real frames a second (16.7 ms a frame, frame generation not counting). This round looks at the CPU side only:
- physdetach lifts the title's 30 fps cap and fixes its physics;
- upscale60 owns card time.

Round 6 (`docs/audit-2026-11-30-round6-cpu.md`) is already routed. Its items are referred to as R6 #n, and they come back here only where today's counters show them larger than R6 estimated.

Paths starting with `G/` are under `AnyXboxX-wt/train/third_party/victory/crates/victory-gpu/src/`, on `exp/train` 2bacd07d.

## Method and caveats

**The profile.** It is the counter lines of `gpud/dev/gpud_3.log` (lowmem's request `20261130T140345379`):
- Build: train 2bacd07d, base.env of 17:50 plus `VRAM_CAP_MB=13200`.
- Spot: canal dock (-2381.6,-5517.2,2.4).
- Window: the two `RESIDENT_ASYNC=0` segments of its ABAB, 17:52:45-17:53:13 and 17:53:46-17:54:14 UTC. That is 56 s and 56 samples of each per-frame line.
- `KEEP_PER_LIST` (since added to base.env) was off in this run.
- Parsed with `AnyXboxX-coord/perfaudit/dev/r7/anat2.py LOG A1 B1 A2 B2` (means of every per-frame line over the windows).

**What was off.** TITLE_PATH, FRAME_PHASES, TITLE_WAITS and BIND_SPLIT were off, so these are not measured:
- the title threads' wall time per thread;
- the title's own code;
- write-fault ms.

Those numbers are estimated below and marked as estimates.

**Static only.** Nothing was run for this round. Every ms saved is an estimate from the counts and the code.

## 1. The CPU frame at the dock, today

The window ran at **20.0 fps, 50.6 ms a frame**, 5.8k draws, 7.7k binds.

The card's clock gives the frame's shape. Our work is queued for about 23 ms. It has none queued for 27.4 ms:
- **16.9 ms because the title had not submitted** (title threads behind);
- **10.5 ms while our submitting thread was still preparing**.

The submitting thread never waited for the card (0.0 ms). So the critical path is title recording first, our serial preparation second, and the card third.

| thread | work per frame now (ms) | at 60 fps (budget 16.7 ms a thread) | verdict |
|---|---:|---|---|
| **title render workers** (critical) | **binding 124.7 ms CPU** in all: descriptor tables 84.0, the rest 36.6 (root views and refreshes, heap pass, state), early textures 4.1; per bind 16.2 us | about 21 ms of wall time over ~6 workers. The b5ae TITLE_PATH run at the house saw 10 title threads run, 92 ms of it ours. | **over**: ours must be at most ~8 ms wall to leave the title's own code its share |
| same, one worker | heap-buffers pass: about 20 capped passes a second, 47k slots a second, ~2.4k slots a frame. Taken one by one at **5.9 us a slot** (logged long passes: 2,706 slots, 21.9 ms, 15.9 of it the take). Estimated **12-16 ms on one thread, about once a frame**. | one pass already eats a whole 60 fps frame on the thread that runs it | **over** |
| same | write faults: 2,770 opened under the shared lock, 1,091 let go by the page bit, 2,601 4 KiB pages opened, 36.8k claim spins. ms not measured; at round 4's 4 us a fault, **~15 ms CPU estimated** | ~2.5 ms wall | over |
| **victory-submit** (serial) | preparing **22.4**: batch_flush 9.4 (8.3 of it waiting for refreshes), ask_once 5.3, run_other 4.3, sync_heaps 1.4, stale_flights 1.35, card_before 1.06, exec 0.16 | must fall to **~10 ms**: every ms here is card idle at the end of the frame (10.5 ms now) | **over by ~12** |
| refresh helpers / beside thread | 8.75 ms refreshing for **38.2 MB copied a frame** (9.3 ms of copies); 6,581 long-refresh pieces; 30.7 wide flushes with 58.6 helper runs and 1,161 wakes | fits on the threads, but the submitting thread waits for it | the wait is the problem |
| relay | landing 9.1 + fetch waits 3.8 = **12.9 ms busy**, 18.1 ms idle; 33.6 flights in 22.9 landings | 77% of a 60 fps frame | tight: R6 #5/#7 |
| heap-sync worker | taking changed pages 3.8, left-to-draws scan 1.3, mirroring 2.1 = 7.2 ms; 31 rounds; submissions waited 1.42 ms for rounds | fits | R6 #10/#17/#18 |
| victory-send | 5.8 ms in ExecuteCommandLists/Signal for 33.5 jobs | fits | - |
| texture threads | prepare 2.7, refreshes 2.8 | fits | - |
| card | ~23 ms busy | upscale60 | - |

Per-frame counts do not shrink at 60 fps: the title draws and submits the same per frame (about 34 submissions, 7.7k binds). So each thread's ms per frame above must fit under 16.7 ms as they stand.

**The two gaps:**
- the title workers need about **-13 ms of wall time**, about -75 ms of our CPU on them, plus the heap-pass spike;
- the submitting thread needs about **-12 ms**.

Everything else fits, apart from the relay being tight.

## 2. What must shrink, ranked by ms saved per effort

The switch names are proposals: none of them exists yet unless the item says so. All are default off. None changes a shader, so none is in the shader key, unless noted.

### 1. The heap-buffers pass on a title thread: give it a time cap, then take it off the title thread (heappass)

**Where:**
- `G/draw.rs:3252` `heap_buffers_first`, run by the first heap-using bind of a frame on a title worker;
- the cap's cut at `G/draw.rs:3365` (`G/heap_pass_cap.rs`);
- the per-slot take at `G/draw.rs:3455-3500` (`mirror_heap_buffer` makes the host view, then `heap_buffer_look`).

**Measured:** about 1 capped pass a frame of up to 2,048 slots, at 5.9 us a slot.
- The cap (`HEAP_PASS_CAP=2048`) was sized against 40-140 ms bursts at 20-30 fps.
- At 60 fps it still leaves a 12-16 ms block on one worker, which is a whole frame.

**Change:**
- (a) A time cap, `VICTORY_HEAP_PASS_CAP_US=2500` (Live): stop taking slots after 2.5 ms and carry the rest, as the slot cap does. This is cheap, but the carry grows unless inflow falls. Inflow is about 2.4k slots a frame; R6 #8 and heappass's `NET_LEFT_OUT` (queued) cut it.
- (b) `VICTORY_HEAP_PASS_ASIDE=1`: run the pass on a victory thread at the title's present, for the next frame. A list's first heap bind joins it only if the pass has not ended. The existing shortcut ("what the title writes between lists of one frame is seen a frame late", `:3276-3278`) already allows this.

**Estimate:** -8..-14 ms on the busiest worker on most frames. p95/p99 down by the same.

**Effort:** (a) small, (b) medium.

**Risk:** (b) is a slot that a bind reads before the aside pass has taken it in. `heap_order::reads` (`:3283`) is where to hold such a bind.

**Note:** `HEAP_PASS_THREADS` was neutral alone and `HEAP_PASS_SPLIT` was dropped: the take-in stays serial.

### 2. Tables made per frame: 9.2k (cpuhot, with heapmirror #479)

**Measured:** 2.9k found ready, 3.2k made ready again, **9.2k made (69.9k slots)**. That is 84 ms of the 124.7 ms of binding.

R6 #1 (unnamed-slot tables, now counted: **4,750 a frame**, in its estimate) and R6 #2 (`buffer_copy` per slot) together save 8-23 ms CPU. That still leaves about 6-7k tables a frame made at about 7 us each.

**For 60:** "made" must fall to about 2k a frame. The only design that gets there is reading title tables in place: heapmirror's `VICTORY_HEAP_MIRROR=2` (`G/heap_mirror.rs`, verdict FIX). Its ABAB was invalid (views 2.4x apart), so judge it again at a camera that holds still (campin).

**Estimate:** -40..-60 ms CPU, -7..-10 ms of worker wall time.

**Effort:** large; the design already exists.

### 3. Tables with a UAV slot are never ready (cpuhot)

**Measured:** 1,577 tables a frame left unready for "a slot shaders write", and 296 for an aliased texture (`G/table_unready.rs:4-8`). Each next bind of such a table is a full make (about 2.4 us) instead of a ready hit (0.12 us).

**Change:** `VICTORY_UAV_TABLE_READY=1`. A ready note for UAV tables that keeps their gpu-write marks: on a hit, re-run only the per-slot write notes (`gpu_writes`, `defer_gpu_write`), not the view lookups.

**Estimate:** -3..-4 ms CPU (title threads).

**Effort:** medium.

**Risk:** a written buffer whose shadow is not marked card-written for that list. Test: a hit must leave the same deferred writes as a make.

### 4. Refresh bytes: 38 MB copied for about 9-19 MB written (submitpipe, with watchcut)

**Measured:**
- The batch_flush wait is the largest part of preparing: 8.3 ms.
- The refreshes copy 38.2 MB a frame.
- The write watch finds 2,229 4 KiB pages written (8.7 MB), and the guards open 2,601 4 KiB pages (10.2 MB).
- So up to 2-4x more is copied than was written. Unwatched ranges copied whole, and ranges the card writes, would explain part of it.

**Change:**
- First, a diag `VICTORY_REFRESH_WHY=1`: copied MB by reason (written pages, whole range unwatched, under card writes, first copy).
- Then `VICTORY_REFRESH_PAGES=1`: inside watched ranges, copy only the pages the asking or the guards report written.
- Code: the flush is `G/host.rs:7238`; long refreshes are cut into 1 MiB pieces at `G/host_flush.rs:65-71`.
- `REFRESH_RUNS=256` (weak KEEP, -1.8 ms) joins runs but still copies them whole.

**Estimate:** -3..-5 ms of preparing.

**Effort:** diag small, change medium.

### 5. Judge what already exists for ask_once and the heap rounds (submitpipe)

ask_once costs 5.3 ms. Of that:
- 3.2 ms is 320 kernel askings over 397k pages, 2,229 of them written;
- 72% of the pages were walked already that frame (the `repeat` line).

The submitting thread also waits 1.4 ms for heap rounds.

Built and still unjudged at the dock:
- `VICTORY_STAGED_PREP=1` (`G/staged_prep.rs`, needs `WATCH_PER_SUBMIT=1`): asks for submission K+1 while K waits for its refreshes;
- `VICTORY_HEAP_ROUND_AHEAD=1` (`G/round_share.rs:34-101`, with `HEAP_ROUND_SHARE`): starts a submission's heap round at the title's ExecuteCommandLists;
- `VICTORY_GATHER_AT_CLOSE=1` (`G/host_ask.rs:83`).

Not to retry:
- `ASK_SHARE` was dropped (+2.5 ms, 1 of 33 kept);
- `ASK_ASIDE` hid nothing (the walk it overlaps takes ~0 ms).

**Estimate:** -3..-5 ms of preparing if STAGED_PREP and ROUND_AHEAD keep.

**Effort:** requests only, one ABAB each at the dock.

### 6. Preludes recorded on the submitting thread (submitpipe)

**Measured:** run_other is 4.3 ms. Of that:
- 230 preludes, 80 recorded: 1.03 ms;
- closes: 0.81;
- resets: 0.94;
- 24 clamps ahead: 0.94;
- waits for pending texture checks: 0.69.

**Change:**
- Judge `VICTORY_PRELUDE_AHEAD=1` (`G/host_run_wait.rs:38`, exists): resets at the list's reset, off the thread.
- Then `VICTORY_PRELUDE_AT_CLOSE=1`: record a list's prelude (state walk, uploads, clamps ahead) on the title thread at its Close, keeping only the ordering checks for the submitting thread.

**Estimate:** -2..-3 ms of preparing.

**Effort:** small (judge), then medium.

**Risk:** a prelude must see title memory as of the submit, not the close. Refreshes stay at preparing; only the recording moves.

### 7. Write faults that come back every frame (watchcut)

**Measured:** 3.9k faults a frame (2,770 opened, 1,091 by the page bit), 2,601 4 KiB pages opened alone, 36.8k claim spins. Estimated ~15 ms CPU on title threads. R6 #10, #14, #19 and #20 cut parts: about 0.5-1 ms plus spins.

**Change:** `VICTORY_FAULT_HOT_OPEN=1`.
- A 4 KiB page opened in 4 frames running stays writable.
- It is answered as written to every asking that covers it (copied, not guarded) until it is unwritten for 8 frames, by hash at the asking.
- R6 #10 limits this to `SHADER_HEAPS`; this generalises it with a budget (at most N MB kept open).
- Code: `G/watch/guard4k.rs:202` (reprotect), `G/watch.rs:5190` (fault path).

**Estimate:** -5..-8 ms CPU on title threads (-1..-1.5 ms wall).

**Effort:** medium.

**First:** turn `TITLE_WAITS=1` on in one dock request to get the fault ms. It is not measured since round 4.

### 8. The relay at 60 fps, and how long the title waits for it (submitpipe; hitchfree for p99)

**Measured:** 12.9 ms busy of 16.7. The title waits on 16 memory values and 24 fences a frame that are met only behind flights.

Existing fixes:
- R6 #5: `CARD_FETCH_INFLIGHT`, queued;
- R6 #7: texback tiling;
- R6 #21: `SIGNAL_EARLY`, built.

**Missing:** how long the title's threads block on those signals. `TITLE_PATH=1` on train now prints `title path waits per frame` and `title path busiest threads per frame` (perfaudit 8a2423a2). A single dock request with `TITLE_PATH=1 TITLE_WAITS=1 BIND_SPLIT=1` sizes items 1, 2, 7 and 8 at once (BIND_SPLIT splits "the rest" 36.6 ms).

**Estimate:** unknown until measured.

**Effort:** one request.

### 9. Streaming remaps (mapfast)

**Measured:**
- A post-teleport hitch frame (f1777, 911 ms) had **54,457 memory remap calls taking 293 ms** on other threads.
- The steady dock had none.
- At 60 fps while driving, remaps land in frames of 16.7 ms.

**Change:** `VICTORY_REMAP_RUNS=1`. Join adjacent pages of one remap request into one map/unmap call per contiguous run, and move the protect and alias work to after the run.

**Estimate:** p99 while moving (hundreds of ms in bursts).

**Effort:** medium; mapfast owns the remap path.

### 10. Clamps-ahead preludes and their sanitize (gpuwaste)

**Measured:**
- 24 clamps-ahead preludes a frame cost 0.94 ms of preparing.
- Sanitize after writers runs 30 passes over 7.5k records; 2.5k readers fell back to the clamp.

**Change:** clamp ahead only records whose writer ran in an earlier submission (the rest are clamped in place by the sanitize pass already).

**Estimate:** -0.5..-1 ms of preparing, plus card time.

**Effort:** small-medium.

### 11. Shader translation bursts after a camera jump (hitchfree)

**Measured:** hitch frames 2 and 1777 had 5.3-6.6 s of shader translation across threads, and the binding threads 1.7 s.

**Constraint:** at 60 fps a moving camera meets new programs more often per second. `NO_WAIT+BACKLOG` (KEEP) keeps draws from waiting, but the translation threads still compete with the title's workers on the same die.

**Change:** `VICTORY_TRANSLATE_OTHER_DIE=1`: translation and pipeline workers on CCD1 at below-normal priority while the world is up.

**Estimate:** p99 only.

**Effort:** small.

## 3. What gets the dock to 16.7 ms (CPU)

**Title workers:**

| change | effect |
|---|---|
| items 2 + 3 plus R6 #1/#2 | ~-60 ms CPU |
| KEEP_PER_LIST | in base now; not in this profile |
| item 7 | -5..-8 ms CPU |
| result | binding falls from about 125 to about 55 ms CPU, **~9 ms of wall time over 6 workers** |
| item 1 | removes the 12-16 ms single-thread spike |

**Submitting thread:**

| change | ms |
|---|---:|
| preparing now | 22.4 |
| item 4 | -4 |
| item 5 | -4 |
| item 6 | -2.5 |
| R6 #6 (`FLUSH_PASS_MERGE`, queued) | -1.5..-4 |
| item 10 | -0.7 |
| result | **~9-10** |

**Relay:** with R6 #5/#7, 12.9 falls to about 8-9 ms.

On paper that fits 16.7 ms a thread, with the card's 23 ms left to upscale60. Two things are missing:
- the title's own code at 60 fps (physdetach);
- the title's waits on our signals (item 8).

One dock request with `TITLE_PATH=1 TITLE_WAITS=1 BIND_SPLIT=1` gives both, plus the fault ms.

**Order by ms per effort:**
1. Requests for item 5 (STAGED_PREP, HEAP_ROUND_AHEAD, GATHER_AT_CLOSE, PRELUDE_AHEAD) and the item 8 diag run.
2. Item 1a (time cap).
3. Item 4's diag.
4. Item 3.
5. Item 1b.
6. Item 7.
7. Item 2 (heapmirror), which is the largest and the longest.

## Refuted or not worth it

- **`SUBMIT_CHUNKS`** (exists): measured worse in submitidle (prep +5..+8 ms). Ranges shared by lists are refreshed once per chunk, and the fixed costs repeat per flight. Not proposed again.
- **More merging of submissions:** `MERGE_SUBMISSIONS` takes along 8.6 title submissions a frame. The submitting thread waits for the title most of the frame, so its queue is usually empty, and wider merging would add latency, not save it.
- **`ASK_ASIDE`:** see item 5.
