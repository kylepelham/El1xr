# Codebase audit (high) of exp/next, 2026-11-30

Scope: the whole repository on `exp/next` at `0ca2e9d9` (`E:\Gta6\AnyXboxX-wt\next`). The first audit (`docs/audit-2026-11-30.md`, run against `main`) found issues that are being fixed; they are left out here.

Method: ten read-only finder passes split by folder, with follow-up passes where coverage was thin, then a verification pass on every candidate. Confirmed: the failure happens as described. Plausible: it can happen, but depends on something the code does not show. Refuted candidates were dropped.

Coverage was partial in these areas, which are very large:
- `descriptor/host/*`
- `texture/*`
- `watch.rs` and `shadow.rs`
- the emit modules

`third_party/leonida`, `PrototypeScarlett` and `site` were not looked at again: they have barely changed since `main`.

The workspace sets no `panic = "abort"`, so a panic on a worker thread unwinds. Several of the hangs below depend on that.

Paths are relative to the repository root.

## Findings, most severe first

1. `tools/dev_serve.py:589` (security, confirmed)
   `make_request` validates only the keys of `--set` (:200-202). It then writes `set K=V` with the value unchecked.
   Failure: `dev.py ask --set "VICTORY_X=1\nexit"` adds an `exit` line to the inbox `.req`. `serve.rs` parses that file line by line (:86, :53), so the request ends the shared gpud game for every queued job and gets around the "a request may not end the game" check at :204. A newline inside `script` gets through the same way.

2. `third_party/victory/crates/victory-gpu/src/queue.rs:138` (correctness, confirmed)
   `present_later` runs `job();` with no `catch_unwind`. It clears `later.pending` (:143) and notifies (:146) only afterwards. `present_beside.rs:139` guards the same kind of job.
   Failure: a panic in the present job leaves `pending` true, and every later title present blocks forever in `while later.pending { LATER.1.wait(..) }` (:1205).

3. `third_party/victory/crates/victory-gpu/src/host_late.rs:589` (correctness, confirmed)
   The victory-relay thread sets `line.settling = true` (:576) and calls `host.relay_land` without `catch_unwind`. Only `relay_land`'s tail (`host.rs` ~4080-4087) clears `settling`, advances `landed_seq` and notifies `LINE_LANDED`.
   Failure: a panic while landing leaves `settling` true. `relay_wait` and `land_before_remap` then wait forever, from the submitting thread, from title threads and from `settle_now`.

4. `third_party/victory/crates/victory-gpu/src/dlss.rs:349` (correctness, confirmed)
   On a feature-key change that is not `live` (:322), the old NGX feature is released at once instead of going through `dlss.retired`.
   Failure: a `VICTORY_LIVE_RES_FIT=1` resize, or an output or colour-size change, frees a feature that lists still in flight will evaluate.
   Related: if creating the new feature then fails, `*guard = Some(None)` (:378) turns DLSS off for the rest of the run and leaks the retired handles.

5. `third_party/victory/crates/victory-shader/src/emit/mod.rs:990` (correctness, confirmed)
   `wide_option.as_ref().map_or(scene_kernel, |v| v == "1")` turns the wave-wide form on by default for the `is_scene_kernel` digests. That came in with commit `05769baa`.
   Failure: with `VICTORY_WAVE_WIDE` unset (neither `base.env` nor the launcher sets it), these shaders get the wave-wide form:
   - CS_Visibility
   - CS_Tree_BatchCull (both variants)
   - CS_TransmissionVolumetrics_Tiled (both variants)
   - CS_CollisionRaytraced
   The comment at :971 says this form puts group barriers in branches and lost the card in runs 121-124. The only off switch is `VICTORY_WAVE_WIDE=0`, which is global.

6. `third_party/victory/crates/victory-gpu/src/texpool/fence_rest.rs:56` (correctness, confirmed)
   With `VICTORY_POOL_FENCE_REST` unset (the default), a returned pool piece is reclaimed once `REST = 2500` ms have passed (`texpool.rs:183`). Whether its submission's fence has completed is not checked.
   Failure: a GPU stall longer than 2.5 s but under the 10 s TDR lets the CPU zero or re-place memory that an in-flight list still uses. The file's own header (:7-17) describes this.

7. `third_party/victory/crates/victory-gpu/src/host_send_thread.rs:418` (correctness, confirmed)
   Tile ops merge into the queued `Tiles` item whenever `state.waiters == 0`. But `wait_done(ticket)` never increments `waiters`; only `wait_until` does.
   Failure: under `VICTORY_PRESENT_BESIDE`, tile ops handed over after a present took its ticket join a job inside that ticket. The present (`pacing.rs:304`) then waits for mappings that came after it.

8. `third_party/victory/crates/victory-gpu/src/descriptor/host/slot_wait.rs:86` (correctness, confirmed)
   `Line::push` drops a change that is already waiting, instead of raising its `after` to the later submission.
   Failure: with `VICTORY_SLOT_WAIT_ALL=1`, the slot is rewritten when the earlier submission finishes while later ones still read it, which is the race this switch exists to stop. The order B(7), C(8), B again also leaves the slot on C. The test at :280-281 asserts the wrong behaviour.

9. `tools/dev.py:176` (correctness, confirmed)
   `acquire_gpu_lock` calls `dev_throttle.clear_card_tests` whenever `builds_free()` is off, including when gpud itself takes the lock back.
   Failure:
   - `_let_tests_run` hands the lock back as soon as waiting card tests have started (`dev_gpud.py` ~836).
   - gpud then takes the lock back and kills those tests before `_drain_card_tests` (:775) can see them.
   - They retry, are held off for `YIELD_GAP_S = 600` s each time, and end `FAIL reason=preempted 6 times`.
   - Result: gates fail whenever the queue is busy.

10. `tools/dev.py:517` (correctness, confirmed)
    `Monitor.feed`, the only status refresh during a launch, runs only after the log shows `mapped at`.
    Failure: during `_room`/`make_room` (up to 360 s) and boot (up to 600 s), `status.json` goes stale. After `ALIVE_S = 15` s, `server_alive()` returns None, which has two effects:
    - A blocking `ask` withdraws its own queued request (`dev_serve.py:267-269`).
    - `gpud_owns_card()` returns None, so `bench`/`capture` stop being refused and can start a second game.

11. `tools/dev_gpud.py:1035` (correctness, confirmed)
    `RoomRefused` subclasses `ValueError` (`dev.py:587`), so `except (FileNotFoundError, ValueError)` records it as `died_why="setup: ..."`, which `classify_end` (:644) reports as a crash.
    Failure: two RAM refusals fail a group's requests with "crashed in two launches". Three in the base session stop the daemon. A machine-memory condition is blamed on a job's build.

12. `third_party/victory/crates/victory-gpu/src/draw.rs:475` (conventions, confirmed)
    Job branches add switches that are already on in code (here `VICTORY_BIND_CACHE`, commit `dd4f930f`).
    Rule: "Every behaviour change sits behind its own `VICTORY_*` switch, default off".
    - Lines of the form `is_none_or(|v| v != "0")` went from 65 on `main` to 104, with at least 31 new default-on names. Helper forms such as `switch(...)` and `match` are not counted, so the real number is higher.
    - Examples: `TABLE_DEFER`, `BIND_CACHE`, `ROOT_BIND_CACHE`, `BIND_SPLIT`, `LOADING_DRAIN`, `ASYNC_HEAP_SYNC`, `LIVE_TEXTURES`, `HEAP_EARLY_ROUNDS`, `LIST_REAP`, `SETTLE_ROOM`, `STEP_INDEX`, `CBV_SNAPSHOT_REUSE`, `LIGHT_REFRESH`, `WATCH_SKIP_VIEWS`, `ASK_SPREAD`, `CARD_CHANGED_LIST`, `EXACT_REUSE`, `RESINFO_MSAA`/`_MIP_BOUNDS`/`_SHAPE`/`_D16`, `WAVE_ZERO_MASK`, `MESH_PRIM_9BIT`.
    - None of these is in `base.env` or the launcher.
    - `TABLE_DEFER`, `BIND_CACHE` and `RESINFO_MSAA` were default-on from their first commit.
    - `SETTLE_ROOM` treats any value other than `0` or `alt` (such as `off`) as on.
    Failure: an OFF/ON ABAB that leaves the variable unset compares ON against ON.

13. `third_party/victory/crates/victory-shader/src/structure.rs:1453` (conventions, confirmed)
    Commit `5c93a9e7` makes killed lanes of pixel programs run on as quad helpers. It is gated only by the thread-local `LIVE_QUADS`, which starts true (:474), and there is no `VICTORY_*` switch.
    Failure: every pixel shader whose `s_wqm` reads the live mask translates differently, and nothing can turn that off for an A/B. The only fallback is the per-shader retry (`emit/mod.rs:474`, `:682`).

14. `third_party/victory/crates/victory-loader/src/target_pool.rs:150` (correctness, confirmed)
    `patch` writes the page `COUNT` first, then the four `lea` sites, and returns `Err` on the first failed write without undoing `COUNT`.
    Failure: with `VICTORY_TITLE_TARGET_POOL_MB` set, a `VirtualProtect` refusal on a later site (`resolution.rs:391`) leaves `COUNT` raised while some `lea`s still point at the title's smaller array, so the title writes into neighbouring globals. The log says "target pool: unchanged".

15. `third_party/victory/crates/victory-core/src/settings.rs:614` (correctness, confirmed)
    `Live::get` stores `bits` and `seen` as two separate atomics.
    Failure: suppose reader A parses the old value, a `set` bumps the generation, and reader B parses the new one. If the stores land as B bits, A bits, A seen, B seen, the cell holds the stale value with the current generation. Every later `get()` returns the old value until the next `set`, so a live switch change silently does not take.

16. `third_party/victory/crates/victory-loader/src/sim_target.rs:168` (correctness, confirmed)
    `set()` writes the 6-7 byte `mov eax, imm; nop/jmp` patch to non-script sites with `copy_nonoverlapping`.
    Failure: `VICTORY_SIM_TARGET_FPS` is live (`settings::on_change` at :282), so after loading it rewrites code the title may be executing, and a title thread can run a half-written instruction. The script site uses one aligned 8-byte store for exactly this reason.

17. `third_party/victory/crates/victory-gpu/src/modmenu/natives.rs:179` (correctness, confirmed)
    `tail` is built as `text.get(cmp + 4..cmp + 14)` (:169), which is 10 bytes. The `k in 0..6` loop reads a 6-byte `0f 88 rel32`, which needs 11.
    Failure: with `VICTORY_MOD_MENU=1`, a match at `k = 5` slices 7..11 and panics during init while the title loads. Fix: `cmp + 4..cmp + 15`.

18. `third_party/victory/crates/victory-gpu/src/modmenu/pins.rs:79` (correctness, confirmed)
    `on() && vehicle::CREATE...any(..) || pedspawn::CREATE...any(..)` parses as `(on() && vehicle) || pedspawn`.
    Failure: with `VICTORY_TRAINER_PINS` off, ped create natives still get a lent script thread, which writes a stack context into the title's thread block (`scriptctx.rs:166`).

19. `third_party/victory/crates/victory-hle/src/modules/xgamesave.rs:195` (correctness, confirmed)
    `load` treats only `NotFound` as "no version"; `current()` propagates every other error.
    Failure: a sharing violation or access denied on the newest manifest fails every read and update of the whole container. The function's own doc says an unreadable newer folder never costs the version below it.

20. `third_party/victory/crates/victory-gpu/src/host_one_pass.rs:189` (correctness, confirmed)
    `Run::work` runs `steps`/`piece` with no unwind guard and decrements `q.open` only after they return.
    Failure: a worker panic leaves `open > 0`, and every other participant, including the submitter, blocks forever in `self.more.wait(q)` (:201). `host_flush_beside.rs:206` has the same unguarded pattern.

21. `third_party/victory/crates/victory-pipeline/src/pack.rs:281` (correctness, confirmed)
    `put()` resets `thread` to false when spawning victory-shader-pack fails, but leaves the queued item in place.
    Failure: `sync()` loops `while !q.items.is_empty() || q.busy` forever (:292), which hangs `victory warm` and the tests that call it.

22. `.github/workflows/tests.yml:4` (test coverage, confirmed)
    The workflow triggers only on push and pull_request to `main`, while `pr_handin.sh:18` opens every job PR with `--base stage`.
    Failure: no hand-in PR runs CI.

23. `tests/test_audio.py:10` (test coverage, confirmed)
    The module-level `skipif` needs `rust/target/release/anyxboxx_xma.exe`, and `dev.py gate` (`dev_gate.py:148`, `:154`) builds only `third_party/victory`. The same applies to `tests/test_textures.py:10-11` and `tests/test_tombox_bridge.py:7-8`.
    Failure: these suites always skip in worktrees, and the gate passes without them.

24. `third_party/victory/crates/victory-gpu/src/copykeep.rs:680` (correctness, confirmed)
    A cached `from_card` verdict keyed on `(source, serial)` skips uploads for `JUDGED_FRAMES = 30` frames without re-hashing the title bytes. `serial` moves only when a copy is recorded (:628, :634-637).
    Failure: with `VICTORY_COPY_DEST_KEEP=1`, a CPU rewrite by the title keeps the card's stale bytes for up to 30 frames.

25. `third_party/victory/crates/victory-shader/src/emit/buffer_address.rs:466` (correctness, plausible)
    `byte = element * stride + off` is computed in 32 bits with no index check.
    Failure: with `VICTORY_HEAP_BUFFER_ADDRESS=1`, index `0xFFFFFFFF` with stride 16 gives `off - 16`, which passes both bounds tests, so the load reads a neighbouring element. Whether the console returns 0 there was not checked.

## Confirmed but left out of the top 25

Paths under `third_party/victory/crates/` unless they start with `tools/`.

**GPU runtime (victory-gpu)**
- `victory-gpu/src/serve.rs:122`: a `.req` that is not UTF-8 is skipped with no log and no `.out`, and retried every 200 ms forever. A sharing violation only retries until it clears.
- `victory-gpu/src/host.rs:4607` → `cores.rs:374-440`: the first thread to submit is pinned to the fast cores, with no check that the thread is ours, and is never restored. Without `VICTORY_ASYNC_SUBMIT` that is the title's own thread; the launcher sets it to 1, so the default launch avoids this.
- `victory-gpu/src/pipeline/recipe.rs:322`: `book.containers[h]` panics in the warm-up when a recipes file names a stage hash that `decode` never checked is present.
- `victory-gpu/src/bake_reuse/keep.rs:277`: with `VICTORY_BAKE_REUSE_KEEP=1`, every retained release allocates and hashes up to 48 MiB synchronously, and adoption does it again (:299).
- `victory-gpu/src/texture/inside_copy.rs:36`: `INSIDE` is never pruned (`forget` does not touch it), and the reuse check compares only `from_parts`. Applies with `VICTORY_PLACED_INSIDE=1`.
- `victory-gpu/src/resource/placed_inside.rs:156`: the `PARTS` key leaves out the placed view's own description and offset, so a view remade at the same address gets a stale subresource map.
- `victory-gpu/src/indirect/raw_check.rs:108`: with `VICTORY_MESH_DISPATCH_ONE=1` and `VICTORY_RAW_CHECK=0`, a mesh record over 65,535 groups reaches `ExecuteIndirect` unclamped.
- `victory-gpu/src/list.rs:386`: `ran.contains(&i)` per detached list is O(lists × ran) per submission (plausible; not measured).
- `victory-gpu/src/watch.rs:2729`: with `VICTORY_QUIET_BACK_WATCHED=1`, a title write to one of our pages between `ours_after` and `ours_flush` is reset and never reported (plausible).
- `victory-gpu/src/wc_skip.rs:33`: `RESERVATIONS` has no free hook, so a freed write-combining reservation reused without `XMemVirtualAlloc` keeps reading as write-combining under `VICTORY_SKIP_WC_BACK=1` (plausible).
- `victory-gpu/src/shadow.rs:3157`: the doc comment says `VICTORY_WIDE_BACK` is off by default; the code (:3179) has it on.

**Mod menu (victory-gpu/src/modmenu), off unless `VICTORY_MOD_MENU=1`**
- `vmcall.rs:656`: a refused pin leaves the weakly held task in `WATCHED`, and `poll` reads its freed memory for up to 90 s.
- `guard.rs:110-118`: the vectored handler takes over faults the title would handle with its own `__try` during a guarded call.
- `vmcall.rs:392-414`, `cheat.rs:489`, `vmcall.rs:230-256`: the asm shims and the generated hook set up non-leaf frames with no unwind info, so an exception crossing them crashes the process.
- `finder.rs:356`: `ACTIVE` never clears after a finder finishes, so every tick locks 8 mutexes for the rest of the session.
- `guard.rs:305-314`: `handler_lock` reads decoded addresses before the guard is active.

**Shader translator (victory-shader)**
- `victory-shader/src/emit/valu16.rs:550`: packed f16 results always use `legacyF32ToF16` and ignore `VICTORY_F16_ROUND_MODE`/`VICTORY_F16_NEAREST`, which the scalar f16 ops honour.
- `victory-shader/src/emit/store_hold.rs:117`: under `VICTORY_CS_STORE_CLAMP_ONLY=glass`, names are matched as substrings anywhere in the container bytes, with broad prefixes such as `CS_SpatialFilter_`.
- `victory-shader/src/emit/uniform_lane.rs:235`: `value_uniform` scans the whole program per lookup with no cache. It runs by default from `valu.rs:897` for every `v_readfirstlane_b32`.
- `GLASS_TRACE` `6d7fe7745ab9c6d8` is hard-coded three times: `victory-shader/src/emit/glass_splice.rs:24`, `victory-gpu/src/pipeline.rs:933` and `victory-core/src/settings/ray_tracing.rs:93`.

**Other crates**
- `victory-pipeline/src/pack.rs:333`, `:524`: a crafted `shaders.idx` with `at < HEAD` underflows `at - HEAD`, and `at + size` is an unchecked add.
- `victory-loader/src/watchdog_s.rs:99`: a `VirtualProtect` failure skips one of the nine sites although the module promises all or none, and the partial result is logged at info.
- `victory-core/src/live_resolution.rs:407`: render width and height are stored as two separate `u32`s, so the title can read a mixed pair.
- `victory-hle/src/modules/cmdline.rs:155`: the narrow command-line exports hand out UTF-8 rather than the ANSI code page, and replace the host APIs with no switch (plausible).
- `victory-hle/src/modules/xmem.rs:185`, `:1047`: `LOW_RESERVATIONS` is never pruned, and `arrange` can match a freed reservation first under `VICTORY_PORT_CONSTANTS=1`.
- `victory-hle/src/modules/window_mode.rs:151`: `WINDOW` is never cleared, so a recreated window is never restyled.

**gpud tooling (tools/)**
- `tools/dev_gpud.py:552`: `Group.of` calls `group_key` with no try, so a request that goes bad between `bad_requests` and `Group.of` crashes the daemon (plausible).
- `tools/dev_gpud.py:784`: `prune` runs only when the daemon exits, so `serve/bin/` gains an exe and pdb for every train build and `--build` worktree while gpud runs.
