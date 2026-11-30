# Codebase audit (high), 2026-11-30

Scope: the whole repository as checked out on `main` at `c4c93bdc` (`E:\Gta6\AnyXboxX`), not `exp/next`. `exp/next` is about 1,890 commits ahead of that, so line numbers may have moved and some findings may already be fixed here; check each against this branch before acting on it.

Method: ten read-only finder passes split by folder, then a verification pass on every candidate. Confirmed: the failure happens as described. Plausible: it can happen, but depends on something the code does not show. Refuted candidates were dropped.

Coverage was uneven. `victory-gpu/src/host.rs`, `draw.rs`, the rest of `watch.rs`, most of `victory-hle`, `third_party/leonida/rdna2spirv.py` and the vendored `libhttpclient-task` code were only searched for risky patterns, not read through.

Paths are relative to the repository root.

## Findings, most severe first

1. `third_party/victory/crates/victory-gpu/src/queue.rs:697` (correctness, confirmed)
   Queue release frees the object before removing it from `WAITING` and never removes it from `LATER.next`.
   Failure: the title releases a queue while victory-submit is in `release_held` (which cloned `WAITING` at :497 and reads `(*q).held` at :501), or while the queue is still listed in `LATER.next`. `present_later` (:142-144) then pushes into the freed queue's `held` and puts the stale pointer back in `WAITING`: use-after-free, heap corruption or a crash.

2. `third_party/victory/crates/victory-gpu/src/queue.rs:506` (correctness, confirmed)
   `Held::Wait` stores the title's fence as a raw `usize` (:848, :856) without taking a reference, and `release_held` later calls `fence::completed` on it.
   Failure: the title queues a wait on a fence and releases the fence before the value is reached (legal in D3D12). The submit thread then reads freed memory.

3. `third_party/victory/crates/victory-hle/src/modules/files.rs:166` (security, confirmed)
   Short paths on a mounted virtual drive have their tail copied after the host root with `..` left intact. Only the long-path `verbatim()` branch drops `..`.
   Failure: `CreateFile`/`DeleteFile`/`MoveFileEx` on `G:\..\..\Windows\x` becomes `<root>\..\..\Windows\x`, which Windows resolves outside the game folder.

4. `third_party/victory/crates/victory-shader/src/emit/lower.rs:612` (conventions, plausible)
   `VICTORY_THREAD_TICKET` is read as `is_none_or(|v| v != "0")`, so the ticket path is on whenever the variable is unset. The RTX 5090 invariant requires `VICTORY_THREAD_TICKET=0`, and the only place that sets it is `tools/lancer_victory.ps1:201`, inside the tuned set.
   Failure: any launch that skips the tuned set (`lancer_victory.ps1 -NoTunedSettings`, `start-neptune.ps1`, `apps/victory` directly, tests) gets `DXGI_ERROR_DEVICE_HUNG` on pixel `6779f6d8f122374e`.

5. `third_party/victory/crates/victory-shader/src/emit/mod.rs:486` (conventions, plausible)
   `VICTORY_WAVE_PAIRS` is on unless set to `"0"`, contrary to the `VICTORY_WAVE_PAIRS=0` invariant, which only the launcher's tuned set enforces (`lancer_victory.ps1:183`).
   Failure: the same launch paths as item 4 translate every wave64 compute shader in paired-lane form. That brings back the 16x16 block artifacts, and the per-hash `VICTORY_WAVE_PAIRS_ONLY` allowlist in `shader_cache.rs` then does nothing.

6. `third_party/victory/crates/victory-gpu/src/fence.rs:110` (correctness, confirmed)
   `SetEventOnCompletion` with a null event on an unreached value returns `E_NOTIMPL` instead of blocking (both paths, :112-113 and :117-118).
   Failure: the title uses the documented blocking form and does not check the HRESULT. It continues at once and reads buffers the GPU has not finished writing.

7. `third_party/victory/crates/victory-gpu/src/texture.rs:2006` (correctness, confirmed)
   With staging from mip `first > 0`:
   - Array textures: the footprint list includes mips 0..first of every later slice, while `part()` (:1206) assumes `mips - first` entries per slice.
   - 3D textures: `count` omits `- first` (:2003-2004).
   Failure: an array texture staged from mip 1 has every slice after 0 detiled into the wrong footprint (garbled textures). A 3D texture staged from mip 1 requests out-of-range subresources.

8. `third_party/victory/crates/victory-gpu/src/texback.rs:295` (correctness, confirmed as undefined behaviour)
   Each subresource slice is built as `pitch * rows * depth` bytes. The buffer is sized to `GetCopyableFootprints`' `total`, which for the last subresource is short by `RowPitch - RowSizeInBytes`. `texture.rs:1487` has the same pattern.
   Failure: the slice runs past the mapped buffer. `texture.rs` then calls `linear.fill(0)` on levels it does not hold, which writes past the end of the staging buffer when `VICTORY_STAGE_POOL_MB=0`.

9. `third_party/victory/crates/victory-gpu/src/texture.rs:1501` (correctness, confirmed)
   `detile` returns early on a `layout.detile` error after `refresh` has stored the new hash (:1391, :1372, :1418) and set `dirty` (:1460).
   Failure: the half-filled texture is uploaded, and the next refresh sees a matching hash and skips it. The corrupt texture stays until the title rewrites those bytes.

10. `runtime/launcher/launcher.cpp:245` (security, confirmed)
    The header copy uses `SizeOfHeaders` without checking it against `file.size()` or `SizeOfImage`. Only the section loop is bounds-checked.
    Failure: a truncated or malformed PE over-reads the file vector or writes past the mapped image.

11. `third_party/victory/crates/victory-hle/src/modules/kernel.rs:57` (correctness, confirmed)
    `GetModuleFileNameW`/`A` (also :68) for the title image call `slice::from_raw_parts_mut(out, size)` without a null check.
    Failure: a call with a null buffer and `size > 0` is undefined behaviour and crashes in `copy_truncated`, where Win32 fails the call.

12. `tools/dev.py:363` (correctness, confirmed)
    `bench` (:363) and `capture` (:400) discard the `(timed_out, returncode)` that `run_timed_victory` returns. The verdict uses only `world_samples > 0` / `frames > 0` and the absence of a device removal.
    Failure: a game crash or launcher failure after a few world frames still prints PASS.

13. `tools/dev.py:384` (correctness, confirmed)
    `capture` creates `cap_<tag>/` with `exist_ok=True`, never clears it, and counts every `*.png` in it (:403).
    Failure: a rerun with the same `--tag` that captures nothing passes on the previous run's PNGs.

14. `runtime/xgameruntime/save_store.cpp:224` (correctness, confirmed)
    `ApplyUpdate` writes each blob atomically on its own but returns on the first failure. By then earlier blobs, and the unchecked `DeleteFileW` erases at :223, are already applied.
    Failure: a full disk or sharing violation on blob k leaves a half-applied save.

15. `third_party/victory/crates/victory-shader/src/emit/lower.rs:585` (conventions, confirmed)
    Several shader-output switches are on unless set to `"0"`, and none is in `base.env`:
    - `VICTORY_WAVE_OWN_BITS` (here)
    - `VICTORY_WAVE_LOCAL` (`mod.rs:545`)
    - `VICTORY_WAVE_DEEP_SKIPS` (`mod.rs:638`, `:740`)
    - `VICTORY_WAVE_LDS_LOOSE` (`mod.rs:714`)
    - `VICTORY_FIRST_HALF` (`lower.rs:1166`)
    - `VICTORY_NAN_GUARD` (`halves.rs:169`)
    Rule: "Every behaviour change sits behind its own `VICTORY_*` switch, default off". The launcher sets `VICTORY_WAVE_LDS_LOOSE=0` explicitly, so the code default is the unwanted value.

16. `third_party/victory/crates/victory-gpu/src/texture.rs:1932` (efficiency, confirmed)
    `staging()` calls `build_staging` (buffer creation and `Map`) with the global `STAGING` mutex held since :1918. `THROUGH` is likewise held across `host.uav_buffer` at :202.
    Failure: every other texture's staging lookup, `forget` (:713) and the sweep wait behind a driver allocation, which serializes streaming and causes hitches. `prepared_staging` (:1943-1955) already shows the unlocked pattern.

17. `third_party/victory/crates/victory-gpu/src/shadow.rs:6862` (efficiency, confirmed)
    `exact()` creates a committed buffer while holding the global `EXACT` mutex. Once the map holds 256 or more live entries, every miss runs a full `retain` scan that frees nothing.
    Failure: ring-position views change every frame, so misses are constant and every recording thread serializes there.

18. `third_party/victory/xtask/src/policy.rs:110` (correctness, confirmed)
    `--staged` lists files with `git diff --cached --name-only` from the AnyXboxX root (`third_party/victory/...`). `EXCEPTIONS` (:32) and full-tree mode (`ls-files`) use victory-relative paths.
    Failure: the pre-commit check judges every staged repository file against victory's allowlist and never matches the `bcpack-tables.bin` exception.

19. `third_party/victory/xtask/src/main.rs:36` (correctness, confirmed)
    `install-hooks` sets `core.hooksPath` to the relative `.githooks`. Git resolves that from the AnyXboxX root, where no `.githooks` exists.
    Failure: after "hooks installed", no pre-commit hook runs and the 524,288-byte cap is not enforced at commit time.

20. `third_party/victory/crates/victory-hle/src/modules/files.rs:425` (correctness, confirmed)
    `GetDiskFreeSpaceW` cuts the path to a volume root only when the host path starts with `X:\`. `\\?\X:\` and `\\server\share` paths are passed through whole.
    Failure: with a long-path or UNC game root, the call fails with `ERROR_DIR_NOT_ROOT`.

21. `tools/dev.py:236` (correctness, confirmed)
    `BUILD_GRACE_SECS` (600 s) is measured from launcher start (:227), and the launcher always builds first (`lancer_victory.ps1:131`).
    Failure: a cold build over 10 minutes is killed with `taskkill /F /T`. Because `timed_out` is discarded, it is reported as a generic `FAIL fps=0.0`.

22. `third_party/victory/apps/victory/src/run.rs:145` (correctness, confirmed)
    `run` prints `title exited with {code}` and returns `Ok(())`, so `main.rs:276-278` logs `runtime exit: code 0`.
    Failure: wrappers and gpud cannot tell a failed title from a clean exit.

23. `third_party/victory/apps/victory/src/translate.rs:518` (conventions, confirmed)
    These switches write game-derived shader bytes without calling `ensure_outside_repo`, and drop write errors with `let _ =`:
    - `VICTORY_DUMP_MATCH` (here)
    - `VICTORY_FAIL_DUMP` (:543)
    - `VICTORY_SHADER_CENSUS` (:648)
    - `VICTORY_EMIT_DUMP` (:701, :753)
    Rule (`core/policy.rs:5-6`): "Every tool that writes such output must call [`ensure_outside_repo`]". :753 writes into the current directory, so a run from the checkout puts game shaders in the tree.

24. `third_party/victory/crates/victory-gpu/src/resource.rs:3573` (efficiency, confirmed)
    On the default path, `PLACED_RAW` gains an entry for every distinct (address, raw filler words) pair. It is never pruned, is range-scanned while `PLACED_TEXTURES` is held, and only feeds the `PLACED_TWINS` counter.
    Failure: the filler words are leftover stack contents, so the set grows for the whole session.

25. `site/index.html:56` (conventions, confirmed)
    `.disk li` draws a coloured 4px left border (coloured per item at :57-59), and `.links a` (:103) are filled rounded buttons.
    Rule (`style.md`): "no left accent borders, no pills or capsule badges ... flat and restrained".

## Confirmed but left out of the top 25

These are lower severity:
- `runtime/xgameruntime/save_store.cpp:218`: the quota check ignores the bytes freed by overwritten or erased blobs.
- `runtime/launcher/launcher.cpp:117-126`: the `GetModuleFileNameW` shim returns `size - 1` with no `ERROR_INSUFFICIENT_BUFFER`, and the A variant returns 0 on a short buffer.
- `third_party/victory/crates/victory-hle/src/modules/net.rs:320`: `WSAConnectByList` refuses without `WSASetLastError` (plausible).
- `third_party/victory/crates/victory-hle/src/modules/dstorage.rs:1418`: `LAST_RUN` is never pruned when `VICTORY_DSTORAGE_STALE_MS` is non-zero.
- `third_party/victory/crates/victory-gpu/src/descriptor/host.rs:1529`: `VICTORY_DYNAMIC_WAIT_MS` defaults to 30 ms, not off.
- Runtime switches that default on: `list.rs:313` `VICTORY_LIST_POOL`, `list.rs:1246` `VICTORY_COPY_OVER_TITLE`, `dstorage.rs:278`, `xmem.rs:378`, `xmem.rs:1340`.
- `third_party/victory/crates/victory-gpu/src/tiles.rs:563`: the texture's `given` lock is held across `CreateHeap`.
- `third_party/victory/crates/victory-gpu/src/texback.rs:286`: a failed `Map` drops the readback silently.
- `third_party/victory/crates/victory-shader/src/emit/lower.rs:6886`: `Reg::V(reg + 1)` on a `u8` register wraps at v255 in release (plausible).
- `third_party/victory/crates/victory-shader/src/emit/intersect.rs:65`: `no_hit()` reads two environment variables on every call.
- `third_party/victory/xtask/src/policy.rs:63`, `:68-71`: unreadable files are skipped and the run still reports ok.
- `third_party/victory/apps/victory/src/main.rs:311`: `victory config` prints POLICY VIOLATION and exits 0.
- `third_party/victory/crates/victory-loader/src/prepare.rs:151`: the relocation page add can overflow on an untrusted PE.
- `third_party/victory/crates/victory-shader/src/native.rs:596`: duplicates `victory-game/src/sgd5.rs:31` `Record::unpack`.
- `third_party/victory/tools/start-neptune.ps1:99`: hardcodes `D:\Neptune-VE`, and `memwatch.ps1:5` polls forever if victory never starts.
- `runtime/gpu_runner/gpu_run.cpp:238-245`: the `Signal`/`SetEventOnCompletion` HRESULTs are unchecked (plausible).
- `tools/dev.py:261-264`: device removal is only detected on lines tagged WARN/ERROR that contain "device removed".
- `third_party/leonida/rdna2spirv.py:17423`: `--assembler python` imports a `spirv_asm` module that does not exist.
- `third_party/leonida/ab_control_flow.py:267-268`: translator runs have no timeout.
- `site/app.js:63`: `navigator.deviceMemory` is capped at 8, so 16 GB+ users get the "plan for 16 GB" warning.
- `PrototypeScarlett/emu/machine.py:156`: copies the whole dict on every unemulated import call.
