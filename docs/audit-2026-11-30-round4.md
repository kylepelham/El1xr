# Codebase audit (high) of exp/next, round 4, 2026-11-30

Scope: the whole repository on `exp/next` at `2a38cd61` (`E:\Gta6\AnyXboxX-wt\next`). Issues from the first three reports are left out, since they are being fixed:
- `docs/audit-2026-11-30.md` (against `main`)
- `docs/audit-2026-11-30-exp-next.md` (round 2)
- `docs/audit-2026-11-30-round3.md` (round 3)

This round went mostly into code the earlier rounds had not read:
- the draw and dispatch recording paths in `draw.rs` and the topology and format tables
- the shader VALU 64-bit operands, LDS sub-dword writes and the widen retry
- the helper-thread pools: `alias_later`, `tex_early`, `heap_warm`, `heap_pass_split`, the xmem side-by-side pool
- `port`, `inplace`, `texpool` trim, `texstore` and the texture streaming helpers
- `native_rt/batch`, the upscale stretch, `capture` and `gpucost`
- `victory-hle` `kernel` and the loader's title-code patchers
- `tools/dev_train.py`, `dev_verdict.py`, `dev_serve.py`, `dev_autovis.py`, `dev_multivis.py` and their tests
- the legacy trees and whatever still points at them

Method: ten read-only finder passes, then a verification pass on every candidate. Confirmed: the failure happens as described. Plausible: it can happen, but depends on something the code does not show. Refuted candidates were dropped.

Coverage is still partial in:
- `descriptor/host`: `follow`, `demand`, `due_index`, `stale_packed`, `repoint`, `heap_cap`, `view_cache`, `buffer_ranges`, `flicker`, `levels_wait`; also `heap_find*` and `tabled_all`
- about 80% of `host.rs` (device setup, CBV snapshot, `ResizeBuffers`) and most other `host_*` files
- `draw.rs` past line 2560 and most of `draw/*`; the `resource.rs` create paths
- the shader `walk_*`, `exchange_*`, `lds_private`, `wave.rs`, `own_bits`, `quad_*`, `vertex_fetch`, `glass_*`, `ir.rs`, `bvh.rs` and `native*` modules
- `victory-core` `render_plan`, `ray_tracing` and `frame_gen`; the loader's `resolution`, `live_render` and `console_insn*`; `victory-game`; `xtask`
- `tools/*.ps1` and `*.sh`, and most of `tests/`

Paths are relative to the repository root. `G/` stands for `third_party/victory/crates/victory-gpu/src/` and `S/` for `third_party/victory/crates/victory-shader/src/`.

## Findings, most severe first

1. `S/emit/valu.rs:999` (correctness, confirmed, default path)
   `src64` handles only the integer inline codes 128..=208. Float inline codes 240-248 fall to `operand()`, which returns f32 bits (`S/resource.rs:2509-2517`), and are zero-extended. RDNA 2 uses the f64 pattern for 64-bit operands.
   Failure: `v_cmp_*_u64`/`_i64` (`S/emit/lower.rs:7691`), `v_mad_u64_u32` src2 (`S/emit/valu.rs:84`) and the 64-bit shifts (`S/emit/valu.rs:112`) see `0x3F800000` for 1.0 instead of `0x3FF0000000000000`, and give wrong results silently. The f64 ops are fine: `fsrc64` uses `INLINE_F64` (`S/emit/float64.rs:171`).
   Fix: an arm before `_ =>`: `Operand::Const(c @ 240..=248) => Ok(self.s.m.int_const(i64t, INLINE_F64[usize::from(c - 240)].to_bits() as i64))`.

2. `S/emit/lower.rs:5516` (correctness, confirmed, default path)
   By default `ds_write_b8`/`b16` (and `_d16_hi`) are lowered as an atomic AND to clear the field, then a separate atomic OR to set it.
   Failure: two lanes writing different bytes to the same LDS location can interleave clear, clear, OR, OR and leave xA|xB, a value no lane wrote. The correct CAS loop exists only behind `VICTORY_LDS_SUBWORD_CAS=1` (`S/emit/isa_fixes.rs:106`, `table.rs:264`, default 0).

3. `G/draw.rs:4521` (correctness, confirmed, default path)
   Only x is split, and only when `group_base(p)` is Some (:4505, `PART = 65_535` at `G/indirect.rs:643`). Every other case calls `Dispatch(x, y, z)` with no check on any dimension.
   Failure: a dispatch with y or z over 65,535, or with x over 65,535 on a program without the `USER_GROUP_BASE` word (`group_base` returns None, :6889-6899), reaches D3D12 unclamped. The dispatch is dropped or the device removed, where the console runs it.

4. `G/draw.rs:4896` (correctness, confirmed, default path)
   `dispatch_mesh` passes the title's group count straight to `DispatchMesh(x, 1, 1)` with no clamp or split.
   Failure: x over 65,535 is an invalid mesh dispatch (dropped draw or device removal). The known `raw_check` item covers only ExecuteIndirect records; this is the direct path.

5. `G/draw.rs:1495` (correctness, confirmed)
   `TRIANGLE_FAN`, `LINE_LOOP`, `QUADS` and `QUAD_STRIP` are relabelled as a triangle list with no vertex or index rewrite; `G/primitive.rs` only expands `RECTANGLES`.
   Failure: fans and quads are read three vertices at a time as separate triangles, so the shapes come out wrong. A `LINE_LOOP`'s line-type pipeline gets a triangle topology, which is invalid in D3D12. The only trace is one `once!` log line.

6. `G/resource.rs:304` (correctness, confirmed)
   Console format 191 is sized at 4 bytes per texel (:143) but is missing from `G/resource/console_formats.rs:26` `STAND_INS`, so the PC gets DXGI 191, `A4B4G4R4_UNORM` (2 bytes per texel).
   Failure: uploads sized at 4 bytes per texel overrun or scramble the texture, and samples read the wrong channels. The comment at :304-305 knows this; the code only logs it.
   Fix: a 32-bit stand-in matching what the console stores, such as `(191, 28)`.

7. `G/draw.rs:1630` (correctness, confirmed, default path)
   `set_constants` resizes the root's constant list to the title's offset plus count, with no check against the root signature's dword count.
   Failure: a large offset allocates up to offset*4 bytes on the recording thread, and `G/draw/root_gather.rs:61` copies the whole vector on every draw.
   Fix: refuse or `once!` when the end passes the signature's dwords for that slot.

8. `third_party/victory/crates/victory-hle/src/modules/kernel.rs:177` (correctness, plausible)
   `GetProcAddress` on the title's own image (NULL becomes the main image at :173) falls through to the host `GetProcAddress`. `host_override` returns None for title images (:204), and nothing walks the title image's export table.
   Failure: the title image was mapped by victory_loader and never registered with ntdll, so the title gets NULL for its own exports. Plausible because the code does not show whether GTA VI ever does this.

9. `.github/workflows/tests.yml:70` (dead code, confirmed)
   `runtime/` (16,463 lines), `rust/` (1,116), `third_party/xbox2windows` (3,748), `third_party/leonida` (26,913) and `PrototypeScarlett/` (17,268), 65,508 lines in all, are reached by nothing on the GTA VI path. victory serves xgameruntime, xmem, d3d12_xs and XCRDAPI itself as HLE modules.
   Failure: CI (`tests.yml:70-71`, `:101-103`), ruff (`:32`, `.github/pull_request_template.md:15`), `AGENTS.md:15-47`, `CLAUDE.md:9-10`, `CONTRIBUTING.md:18`, `:74`, `docs/day-one.md` and `docs/fr/*` still treat these trees as live, so contributors build, lint and fix code the game never runs. The earlier audits spent findings on bugs there.

10. `S/emit/mod.rs:1225` (efficiency, confirmed, default path)
    `Err(_) => emit_program(c, native, p, st, io, res)` repeats the lowering that produced `original` with identical inputs; nothing the lowering reads changed in between.
    Failure: every compute program that stops at `LANE_MASK` where widen also fails is translated a third time and gets the same error back, on the draw-time cache-miss path.
    Fix: bind `e @ Err(ShaderError::Unsupported { what, .. })` and return `e`.

11. `tools/dev_train.py:405` (correctness, confirmed)
    `save_result` unlinks the old record and writes the new one in place, with no temp file and rename. `load_results` (:401) parses each record with no try.
    Failure: Ctrl+C during a save or a full E: leaves a truncated `NN_*.json`, and every later `train`/`look` dies with a `JSONDecodeError` until someone deletes it.
    Fix: use `write_whole` (`tools/dev_serve.py:196`).

12. `tools/dev_verdict.py:210` (correctness, confirmed)
    `set_verdicts` counts every record with `ok` false as a failure and returns DROP. It ignores `prewarm_failed` (written at `tools/dev.py:2030`; `dev_look.py:79` and `dev_runner.py:46` handle it) and `resets_before`/`resets_after`.
    Failure: a switch whose arm never launched is reported DROP instead of inconclusive.

13. `tools/dev_serve.py:295` (correctness, confirmed)
    The request id is the UTC time to the millisecond plus the job name cut to 24 characters, with nothing making it unique.
    Failure: OFF and ON `ask --submit` calls from one job in the same millisecond get the same id, `write_whole`'s `os.replace` makes the second overwrite the first, and both `--result` calls read the same answer. Two jobs sharing a 24-character prefix can collide too.

14. `tools/dev_autovis.py:248` (correctness, confirmed)
    The per-run cache is written in place (:256) and read with `json.loads` and no try. Same at `tools/dev_multivis.py:114`.
    Failure: a truncated cache makes every later `after_arm` report visual=error, and it is never rewritten because the read raises first. `train --autovis` (`dev.py:2010`) has no try and crashes.

15. `tests/test_dev_gpud.py:986` (test coverage, confirmed)
    The test assumes the heartbeat wrote `status.json` within 100 ms and rewrote it within another 50 ms; :992-993 has the same pattern.
    Failure: the gate runs pytest at below-normal priority beside builds, so the first read raises `FileNotFoundError` or `updated` has not moved, and the gate fails at random.

16. `tests/test_dev_throttle.py:519` (test coverage, confirmed)
    The test sleeps 80 ms and asserts the grandchild is still running, which is also the state if the 30 ms rescan never ran.
    Failure: under gate load it passes without exercising the "spare the grandchild" path.

17. `tools/dev_serve.py:270` (correctness, confirmed)
    Only the first `--abab` value is merged into `sets`, which `unsafe_values` checks; value B is never validated up front.
    Failure: a B value with a line break passes `queue_request`, `_send` (:721-726) later drops that segment's mark and set lines, and the request fails about 20 s later with "the game did not answer", blaming the game. No injection reaches the game.

18. `G/alias_later.rs:163` (correctness, confirmed)
    The worker runs `let ok = work();` with no `catch_unwind`, and `finish(number)` (:174) runs only if it returns.
    Failure: with `VICTORY_ALIAS_LATER=1`, a panic in the mapper kills the thread; `DONE` never advances, and every submission, signal and present waiting on it spins forever in `wait_for` (:203-209).

19. `G/tex_early.rs:73` (correctness, confirmed)
    `Group::run` decrements `state.open` (:77) only after `job()` returns, with no unwind guard.
    Failure: with `VICTORY_TEX_EARLY`, a panic in a job kills a pool thread and the submitter waits forever in `join` (:206).

20. `third_party/victory/crates/victory-loader/src/sim_step.rs:167` (correctness, plausible)
    Each title-code patcher does `VirtualProtect` RWX, a write, and a restore of the old protection, with no shared lock. `sim_free`'s thread (`sim_free.rs:123`), a live `VICTORY_SIM_MAX_STEP_MS` change, `frame_rate.rs:254-258` and `sim_target.rs:158-170` all do this.
    Failure: if two sites share a page, one patcher can restore RX between the other's protect and write, giving an access violation in our own code. The shared page at +0x2226000 was not confirmed.

21. `G/native_rt/batch.rs:52` (correctness, confirmed)
    `must_flush` adds a barrier when a top level follows pending bottom levels, but not when a bottom level follows a pending top level that reads it; `pending` tracks only destinations.
    Failure: with `VICTORY_NATIVE_BVH_BATCH=1`, a TLAS build followed by an in-place rebuild of one of its BLASes records a read and a write of that buffer with no UAV barrier.
    Fix: track a pending top level and add `|| (!top && self.tops)`.

22. `G/stretch.rs:194` (correctness, confirmed)
    `typed()` maps only typeless formats 1, 9, 23 and 27; every other typeless format passes through unchanged.
    Failure: with `VICTORY_UPSCALE=stretch`, or as the fallback when NGX cannot run, a B8G8R8A8_TYPELESS (90), R16G16_TYPELESS (33) or R32_TYPELESS (39) source or output gets an invalid view at :307-308. The stretch reports success while writing nothing.

23. `G/texpool.rs:979` (conventions, confirmed)
    `heap_pool_trim` (:979) and `trim_slack` (:957) call `let_go(Which::Texture, freed)`, which drops texture blocks on the caller instead of handing them to `maker::later`.
    Failure: with `VICTORY_TEXTURE_BLOCK_THREAD=1` plus `VICTORY_HEAP_POOL_TRIM` or `VICTORY_POOL_SLACK_MB`, heaps are released on the heap_trim/poolslack thread, breaking `G/texpool/maker.rs:2-4` and the per-pool `fence_rest` timing.

24. `G/port.rs:149` (efficiency, confirmed)
    `place_in` holds the global `REGIONS` mutex while `open_region` runs `MapViewOfFile`, a `VirtualQuery` walk and `OpenExistingHeapFromAddress1` (:195-207), and while `CreatePlacedResource` runs (:162).
    Failure: with `VICTORY_PORT_CONSTANTS=1`, every other `place_for` and `forget` caller waits behind one region's open, which can walk up to 512 MiB.

25. `G/descriptor/host/view_addresses.rs:47` (correctness, confirmed)
    Each slot's 64-bit address is written as two separate volatile dword stores while shaders read it. The comment at :44-45 only covers single dwords.
    Failure: with `VICTORY_HEAP_VIEW_ADDRESS=1`, a slot rewritten while a submission that reads it is still on the card can be read as the new low dword with the old high dword, giving `TraceShadowRays` a wrong acceleration-structure base.

## Confirmed but left out of the top 25

**Threads and counters (G)**
- `G/host.rs:4046`, `:4573`, `:5092`: `FINISHED` uses plain stores and can go backwards. This errs on the safe side (objects stay parked longer, in-flight checks stay pessimistic). Fix: `fetch_max`.
- `G/heap_warm.rs:160`: `unwrap_or_default` swallows worker panics, so the warm is quietly incomplete (`VICTORY_HEAP_WARM`). `heap_pass_split.rs:129` re-raises instead.
- `G/heap_pass_split.rs:117-124`: spawns scoped threads on every pass (`VICTORY_HEAP_PASS_SPLIT`).
- `third_party/victory/crates/victory-hle/src/modules/xmem/side_by_side.rs:415-422`: when no worker starts, batches are pushed and never popped, so they leak (`VICTORY_MAP_THREADS>1`, only when every spawn fails).

**Diagnostics (G)**
- `G/capture.rs:416`, `:633`, `:735`: slices `RowPitch*Height` past the readback buffer; `:787` does it right (`VICTORY_CAPTURE`).
- `G/gpucost.rs:106`: `LISTS` entries are never removed, so released lists leak their query heap and readback buffer (`VICTORY_GPU_COST`).

**Shader (S)**
- `S/spill.rs:207`: a spilled S(16) can alias a system SGPR when user plus system SGPRs pass 16 (plausible, latent; the root signature keeps about 2 registers today).
- `S/emit/half_meet.rs:128`: reserves all spare LDS and zeroes about 7,000 dwords per thread. Only for the defrag shader `CS_DefragHeap_ComputeRelocations`, on unless `VICTORY_DEFRAG=0`.

**Textures and memory (G)**
- `G/texstore.rs:403`: once `KEPT` (4 GiB) is full, every find re-reads the whole `.lv` file (`VICTORY_TEXTURE_STORE`).
- `G/texture/settle_reread.rs:186`: `LEFT` holds duplicates; bounded, but lags under sustained streaming (plausible).
- `G/target_reuse.rs:149`: linear scan under lock on every upload, and entries never expire (plausible).
- `G/texture/stream_ahead.rs:129`: `COVERS` is keyed by a resource pointer that can be recycled (plausible).
- `G/inplace.rs:596`: `ALIASES` views are never unmapped, and a failed map is stored as 0 and never retried (`VICTORY_QUIET_BACK`).

**Legacy C++ runtime** (dead tree, item 9)
- `runtime/xgameruntime/frame_counter.cpp:123`: `SetWindowTextW` under a mutex.
- `runtime/xgameruntime/user_interface.cpp:73`: double close; also `store_interface.cpp:63` and `package_interface.cpp:172`.
- `runtime/tls/anyxboxx_tls.cpp:129`: TLS race.
- `runtime/xmem/physical_pages.cpp:347`: never freed.
- `runtime/xgameruntime/game_config.cpp:24`: re-read on every call.

**Not verified** (finder notes only): `G/bvh_hook.rs:307` counters; `G/shader_prefetch.rs:114` lock; `G/framegen.rs:644` render 0; `G/copies.rs:204` diagnostic lock; `S/emit/lower.rs:4533` env reads.

## Refuted this round
- `G/rt_diag.rs:139`: when `group_of` returns None the group size is unknown, so there is nothing to divide the thread counts by. A once log would be the most to add.
- `third_party/victory/crates/victory-hle/src/modules/gameinput/pad_script.rs:98`: duplicates round 3.
