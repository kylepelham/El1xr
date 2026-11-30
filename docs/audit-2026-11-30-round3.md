# Codebase audit (high) of exp/next, round 3, 2026-11-30

Scope: the whole repository on `exp/next` at `bf51586d` (`E:\Gta6\AnyXboxX-wt\next`). Issues from the first two reports are left out, since they are being fixed:
- `docs/audit-2026-11-30.md` (against `main`)
- `docs/audit-2026-11-30-exp-next.md` (round 2)

This round went mostly into code the earlier rounds had not read:
- `descriptor/host/*`
- the texture, texpool and defrag code
- `resource/*`, `list/*` and `indirect/*`
- the rest of the shadow and watch code
- DLSS-G, native ray tracing and the pipeline library
- the trainer menu
- the shader image, buffer and SOP lowering
- the rest of victory-hle and victory-core
- `tools/dev_throttle.py` and `tools/lancer_victory.ps1`

Method: ten read-only finder passes, then a verification pass on every candidate. Confirmed: the failure happens as described. Plausible: it can happen, but depends on something the code does not show. Refuted candidates were dropped.

Coverage is still partial in:
- `descriptor/host/*`: commit, follow, `due_index`, `stale_packed`, `repoint`
- `texpool`
- the shader `halves`, `walk_*`, `lds_*` and `exchange_*` modules
- parts of `native_rt`

`runtime/third_party/libhttpclient-task`, `third_party/xbox2windows` and `rust/` were not reached.

Paths are relative to the repository root. `G/` stands for `third_party/victory/crates/victory-gpu/src/` and `S/` for `third_party/victory/crates/victory-shader/src/emit/`.

## Findings, most severe first

1. `S/buffer.rs:466` (correctness, confirmed, default path)
   A typed `buffer_store_format_*` refuses only `offen` or a nonzero immediate offset. It then writes at `index.unwrap_or(0)` and ignores `off`, which holds `soffset`, the `built_offset` base and `extra` (:102-138).
   Failure: a store whose `soffset` or descriptor base is nonzero, or one without `idxen`, silently writes the wrong element. The typed load path (:577) refuses the same computed offsets.
   Fix: refuse when `off` is computed or a nonzero constant, as the load does.

2. `tools/dev_throttle.py:1042` (security, confirmed)
   `clear_card_tests` treats a `card_tests/<pid>` marker as live on `psutil.pid_exists(pid)` alone, then kills that pid's child tree through `preempt` (:1054).
   Failure: a test run killed hard (TerminateProcess skips the `finally` at :985) leaves its marker. Once Windows reuses the pid (Kyle's browser, an editor, another job's cargo), the next gpu-lock taker kills that process tree.
   Fix: store the create time in the marker and require it to match, plus a `dev.py` cmdline.

3. `G/descriptor/host/heap_remap.rs:694` (correctness, plausible)
   `FULL_TABLES` drops its oldest entry at 16 (`tables.remove(0)`, also :655-657) with no liveness check. That heap's `Packed` keeps the raw table pointer, and `put()` writes through it (:309-311, :714).
   Failure: under `VICTORY_HEAP_CAP=4/5`, once the title has made 16 more view heaps, a live packing heap loses its remap table: `root()` (:979) returns None. Its puts then go into freed upload memory once the lists that kept the buffer retire.

4. `G/descriptor/host/heap_remap.rs:1199` (correctness, confirmed)
   When `ready_pass` runs out of budget at made index n, it sets `left = n.min(made.len())`. But `untake` (:524-527, called at :1221 with `made[len-left..]`) needs `made.len() - n`.
   Failure: under `VICTORY_HEAP_CAP=3/4/5`, a pass that hits the 1.5 ms or 16 MB budget puts back the last n views instead of the unhandled ones. The views in between stay `Stage::Made` with their table entry on the null slot. A rescan returns `Placed::Same` (:406-411), so those textures read null until the title rewrites the slot.
   Fix: `left = made.len().saturating_sub(n);`

5. `S/image.rs:961` (correctness, confirmed, default path)
   The `image_load_mip` branch is tested before the `uav` branch, so a UAV `textureLoad` gets the console mip as its mip operand. DXIL requires undef there.
   Failure: any `image_load_mip` from a storage image fails validation and the pipeline is refused.

6. `S/sop.rs:109` (correctness, confirmed, default path)
   `half()` returns `operand()` as the low dword and a sign fill as the high dword for inline constants. `inline()` encodes floats as f32 bits (`resource.rs:2504-2517`), but GFX10 uses the f64 encoding for 64-bit operands.
   Failure: `s_mov_b64 s[0:1], 1.0` yields `0x3F800000:0` instead of `0:0x3FF00000`, and -1.0 gets hi `0xFFFFFFFF`.

7. `S/image.rs:849` (correctness, plausible)
   `image_sample_lz_o` (op 62, in every stage) and non-pixel `image_sample_o` (:619) pass offsets built with shl/ashr (:545-553). Unlike the pixel op-60 path (:632-650), they have no immediate or range check and no refusal.
   Failure: a non-constant or out-of-range offset reaches `sampleLevel` as a computed value, and the pipeline is refused. Constant words are folded by `bitcode/opt.rs:446-449`.

8. `S/image.rs:867` (correctness, plausible)
   The fix that reads `image_gather4_l`/`_l_o` at the requested level is gated on `coords == 2 && spatial == 2`. Arrays and cubes fall through to `textureGather`, which has no level operand.
   Failure: depth-pyramid or cube-shadow gathers on array or cube textures read mip 0.

9. `G/list/barrier_dedup.rs:93` (correctness, confirmed)
   Transitions are merged per whole texture (:63-71). Only UAV round trips become UAV barriers (:82); every other round trip is removed.
   Failure: with `VICTORY_BARRIER_DEDUP=1`, a call moving mip 0 RT to SRV and mip 1 SRV to RT collapses into an RT to RT round trip, which is deleted. The next draw can sample mip 0 before its writes are flushed. The same happens for COPY_DEST and DEPTH_WRITE round trips.

10. `tools/dev_throttle.py:1007` (correctness, confirmed)
    `card_waiting` counts a `card_waiting/<pid>` marker as live on `pid_exists` alone.
    Failure: a test killed while waiting leaves its marker (the unlink at :978 never runs). If that pid is reused, gpud (`dev_gpud.py:805`, `:815`) keeps yielding for a waiter that never comes.

11. `G/dlssg.rs:448` (correctness, confirmed)
    DLSS-G's `color_width`, height and format are set once from the first swap chain and never updated when `host.rs:8766` calls `ResizeBuffers`.
    Failure: with `VICTORY_FRAME_GEN=dlss`, a title or live resolution change leaves the back-buffer tag (:888-889) and `slDLSSGSetOptions` describing the old size. A smaller buffer is tagged past its extent, and a larger one gets cropped generated frames.

12. `G/native_rt.rs:250` (correctness, confirmed)
    `copy()` makes `dest` an alias holding `src.buffer.clone()`.
    Failure: with `VICTORY_NATIVE_BVH=1`, a later in-place rebuild of the source (the fits path at :614-617) changes the copy's geometry too, and every top level naming the copy traces the new mesh.

13. `G/native_rt.rs:528` (correctness, confirmed)
    Bottom levels get `used = frame` only inside `if read { ... }`, while the build continues on the on-card path when the read failed.
    Failure: with `VICTORY_NATIVE_BVH_GPU_INSTANCES=1`, bottom levels referenced only by on-card top levels are swept after `IDLE_FRAMES` (:366-375), and the geometry vanishes from ray tracing.

14. `G/query_real.rs:153` (correctness, confirmed)
    The open-query map holds one query per command list, so a second begin auto-ends the first. The first query's own `EndQuery` is then dropped as unmatched (:195).
    Failure: with `VICTORY_REAL_OCCLUSION_QUERIES=1`, overlapping occlusion queries (legal in D3D12) get truncated counts, possibly 0, so visible objects can be culled.

15. `G/query_real.rs:250` (correctness, confirmed)
    `resolve` checks only the range against the heap count. It does not check that each index was begun and ended on a DIRECT list.
    Failure: undefined query values are written over title memory. The old path wrote a fixed "visible" value.

16. `G/snap.rs:310` (correctness, confirmed)
    Readback buffers are sized to `GetCopyableFootprints`' `total` (`pitch*(h-1) + row bytes`), but the slice is `pitch*h`. The same applies at `G/report/bundle.rs:254` and `G/screenshot.rs:110`.
    Failure: at widths where row bytes are not 256-aligned, the slice reads up to 255 bytes past the buffer (undefined behaviour). This is the known `texback.rs` pattern, in three files no earlier round covered.

17. `G/pipeline/library.rs:916` (correctness, confirmed)
    `replace_library` (:988) never removes an existing `host-pipelines.next` after a successful in-place rename, and `Blob::of` (:241) always promotes `.next` over the library.
    Failure: a transient sharing violation leaves `.next` behind. A later in-place save, then a restart, renames the stale `.next` over the newer library, losing every pipeline saved since and bringing compile stutter back. The save is also logged as "left beside".
    Fix: `let _ = std::fs::remove_file(dir.join(NEXT_FILE));` after a successful rename.

18. `G/modmenu/mod.rs:207` (correctness, confirmed)
    `found::load()`/`apply()` take native hashes from `%LOCALAPPDATA%\victory\trainer_found.txt` with no build identity. `rawcall` keys its cache by `build_name()` (`rawcall.rs:279`) to avoid exactly this.
    Failure: after a GTA VI update, cached tp, health and vehicle hashes are called with their old slot layout. If a hash now names another native or signature, pointer slots can write to game memory.

19. `G/priority.rs:181` (correctness, confirmed)
    `VICTORY_DSTORAGE_PRIORITY` and `VICTORY_HELPER_PRIORITY` are `Apply::Live` (`table.rs:152`, `:237`), but their readers cache the startup value in a `OnceLock` (:181-184, :126-129). The live hooks only update threads that already exist.
    Failure: with `VICTORY_DSTORAGE_WORLD_BOOST` on, workers reset to the startup value when the boost window ends (`dstorage_boost.rs:66`), undoing a live change. Helper threads started after a change take the startup value. A live A/B on either switch judges a mix.

20. `G/draw.rs:2237` (conventions, plausible)
    Commit `cd919872` (a perf refactor) caches host vertex and index buffer views (also :2281) with no `VICTORY_*` switch. The views are rebuilt only when the list pointer or `list.changes` changes.
    Failure: replacing or growing a shadow copy at the same title address does not bump `list.changes` (`shadow.rs` has no `fetch_add`), so later draws can bind the old `BufferLocation` and skip refresh, and nothing can turn the cache off.

21. `G/texture/hash_behind.rs:228` (correctness, confirmed)
    The look threads run `job()` with no `catch_unwind` and skip the idle accounting on unwind (:229-231). A failed spawn is only logged (:207-209).
    Failure: with `VICTORY_TEXTURE_HASH_BEHIND=1`, a panic kills a thread for good. That texture stays `Pending`, so `look()` returns `Skip` forever (:108) and its texels stay stale. With every thread dead, the queue and its staging buffers grow without bound.

22. `G/watch/holes.rs:73` (correctness, confirmed)
    `lookup_or_query` runs `VirtualQuery` outside the lock and inserts the result with no version check. `kept_end`'s `told` counter and `hole_marks`' compare-and-swap both guard this race; this path does not.
    Failure: with `VICTORY_HOLES_ONCE`, a commit plus `holes::forget` between the query and the insert caches a stale "uncommitted" answer for up to N frames. Guard walks then skip memory the title writes.

23. `G/indirect/card_budget.rs:110` (correctness, confirmed)
    Slots keyed by budget-buffer GPU address are only ever inserted, and `next` stops at `SLOTS = 16,384`.
    Failure: with `VICTORY_BUDGET_ON_CARD=1`, a list reusing a dead list's address inherits its state (Used goes to Lost) and stays on PC memory. After 16,384 addresses every new list falls back silently.

24. `G/list/uav_clear.rs:98` (efficiency, confirmed, default path)
    `uav_clear::record` creates a one-slot CPU descriptor heap on every call and drops it at the end.
    Failure: every console UAV clear (`VICTORY_CONSOLE_UAV_CLEAR` is on unless set to 0, `list.rs:2823`) and every `VICTORY_ZERO_OUT` clear creates and destroys a driver heap on the recording path.

25. `tools/dev_throttle.py:781` (correctness, confirmed)
    `builds_aside` sets build and worktree tools to the idle priority class (:754), but its `finally` restores only CPU affinity. `builds_idle`'s cleanup (:213) re-raises only `_build_tree` processes.
    Failure: worktree tools with no cargo parent that are caught during a loud run stay at idle priority for good.

## Confirmed but left out of the top 25

**Trainer menu (G/modmenu)**
- `G/modmenu/spawn.rs:83`, `:96`: with `VICTORY_TRAINER_DIRECT=1`, the God mode and Wanted getters return the shared note text. `step_value` (`menu/state.rs:1007`) then falls back to index 0, so God mode cannot be turned off from the menu and Wanted always steps from level 0.
- `G/modmenu/spawn.rs:111`: one global `cheat::STATE.note` feeds the God, Wanted, Heal, Vehicle and Weapon rows, so they all show the same text.

**victory-hle**
- `third_party/victory/crates/victory-hle/src/modules/gameinput/pad_script.rs:98`: `start + hold` overflows for a `VICTORY_PAD_SCRIPT` entry such as `A@1e19+1e19`. The panic happens inside the `SPANS` `LazyLock` on the input path, and every later access panics too. Use `checked_add`.
- `third_party/victory/crates/victory-hle/src/modules/dstorage/timing.rs:65-72`: with `VICTORY_DSTORAGE_TIMING=1`, reads dropped by `close_lane` (`dstorage.rs:878`) leave their `SUBMITTED` entries forever.

**Diagnostics and native ray tracing (G)**
- `G/hitch/stacks.rs:312`: `VICTORY_HITCH_STACKS=1` suspends threads, then calls `RtlLookupFunctionEntry`/`RtlVirtualUnwind`. A suspended thread holding the loader's function-table lock (for example mid exception dispatch) hangs the sampler, and that thread is never resumed (plausible).
- `G/native_rt.rs:520-521`: the top-level instance count from the title is unbounded before `vec![0u8; n * 64]`, so a garbage count aborts the process.
- `G/native_rt/gpu_instances.rs:188`: `CreateCommittedResource` for a fresh instance array on every on-card top-level build, every frame, on the recording thread. `native_rt.rs:799` uploads per packed geometry.

**Textures, defrag and resources (G)**
- `G/texture/staging_flight.rs:94-100`: `recorded()` stamps `sent[slot]` without the staging's `last` lock. With `VICTORY_STAGING_FLIGHT_WAIT=1`, a detile can pick `Here` just before a copy from that slot is recorded (plausible).
- `G/defrag.rs:188-190`: `armed_seen` assumes the zeroing copy's list was submitted by the next meter tick. If it wasn't, the cap read meets a buffer still in COPY_DEST (plausible, `VICTORY_MEET_POLLS`).
- `G/defrag.rs:255-256`: `DEFRAG_COUNTER` and `CAP_READ` are held across `send_thread::wait_idle()` and `ExecuteCommandLists` (plausible).
- `G/texpool/reuse.rs:145`, `G/defrag.rs:259`: a failed `Signal` returns before `sent` advances, so the next round resets the allocator while the list may still run (plausible; only on device error).
- `G/resource/unordered_now.rs:40-44`: plain `*` on title-supplied width, height, depth and samples. A huge description panics in debug or wraps in release.
- `G/resource/idle_sweep.rs:107-118`: `take()` evicts slots and retires copies with the all-textures lock held. No inverse lock path was found (plausible).
- `G/descriptor/host/heap_remap.rs:412`: freed packed slots are reused after `REUSE_AFTER = 4` frames, counted in frames rather than fences (plausible, low).
- `G/pixel_watch.rs:1666`: with more than 16 present readbacks in flight, buffers go back to the pool before their fence (`VICTORY_PIXEL_WATCH`, diagnostic).
- `G/flicker_catch/pass.rs:323`: if the worker can't spawn or has died, an in-flight readback buffer goes straight back to `FREE`.
- `G/query.rs:84`: a query heap's final Release frees the host heap even if queued lists still use it. This would be the title's own error on console too (plausible).

**Tooling**
- `tools/lancer_victory.ps1:469`: switches are written into the caller's `$env:` and never removed. Two runs from one interactive PowerShell leak into each other, including `-Dred`, which leaves DRED on. dev.py and gpud start a new process each time and are not affected.
- `tools/dev_seed.py:69`: seeding robocopies `AnyXboxX-wt/train`'s live `target/<profile>` with no lock while train may be building (plausible).

## Refuted this round
- `G/descriptor/host/format_cast.rs:45`: depth formats classed as colour can't reach view creation; `descriptor/host.rs:5836` rejects typed depth host textures first.
- `G/texture/prepare.rs:955`: `make_ready_ahead` lacks `keep_alive`, but its only caller (`bake_ahead.rs:280-282`) holds a reference.
- `G/texture/gpu_detile.rs:375`: `detiler()` is a `OnceLock`, and `plan()` makes no `Gpu` without it, so the no-dispatch path is unreachable.
