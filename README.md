<div align="center">

![El1xr: Grand Theft Auto VI for Xbox Series, running on a Windows PC. About 16 fps in the diner scene at 3840x2160 output (rendered at 2560x1440 by the game's own upscaler) on an RTX 5090 (frame-weighted, two runs), 1 refused pipeline, 24.6 s from launch to the world, playable as of 28 November 2026](docs/images/hero.svg)

**English** · [Français](docs/i18n/README.fr.md) · [Español](docs/i18n/README.es.md) · [Deutsch](docs/i18n/README.de.md) · [Italiano](docs/i18n/README.it.md) · [Português](docs/i18n/README.pt-BR.md) · [日本語](docs/i18n/README.ja.md) · [中文](docs/i18n/README.zh-CN.md) · [Русский](docs/i18n/README.ru.md)

</div>

El1xr runs the Xbox Series version of Grand Theft Auto VI (build 1.0.2.1) on a Windows PC. It is Bone/Nevaa's project. The game's own x86-64 code runs natively on your processor. Its console system calls, Direct3D 12.X commands and RDNA 2 shaders are translated for the PC as the game runs. There is no CPU emulation and no game content in this repository: you bring your own copy.

## Status

> [!NOTE]
> **As of 28 November 2026, GTA VI (Xbox Series, build 1.0.2.1) boots, reaches the menus and is playable in the open world on Windows.** In the latest quiet pair of test runs (batch 5, RTX 5090, 3840x2160 output, rendered at 2560x1440 by the game's own upscaler) the diner scene runs at about 16 fps: 15.5 and 17.0 fps, frame-weighted over the minute from 20 to 80 s after the world appears. That is about half of the next goal, a steady 30 fps. After that come no hitches and no visual faults. Earlier figures of 21.6-26.0 fps came from an older measure that reads higher (see Performance).

![Milestones: boots, main menu and in-game by 24 November 2026; playable on 27 November 2026, now about 16 fps in the diner scene; 30 fps next; stable in progress](docs/images/milestones.svg)

| Milestone | Status | Evidence | Date |
|---|---|---|---|
| Executable runs | Done | The Xbox Series 1.0.2.1 executable starts on Windows. Its x86-64 code runs natively. | by 24 Nov 2026 |
| First frame | Done | The startup animation and legal screens render without flicker. | by 24 Nov 2026 |
| Main menu | Done | Profile screen, first-run settings, legal screens, loading screen and pause menu all work. Menus run at 30 fps (RTX 4070 SUPER). | by 24 Nov 2026 |
| In-game | Done | The game reaches the open world and the character moves under player control. A 13-minute session in the prison ran at about 4 fps (RTX 4070 SUPER). | by 24 Nov 2026 |
| Playable | Done, below target speed | The game plays at about 16 fps in the diner scene at 3840x2160 output, rendered at 2560x1440 by the game's own upscaler (RTX 5090; two quiet batch 5 runs, frame-weighted). An older measure that reads higher gave 21.6-26.0 fps in runs of 110 to 460 seconds. | 28 Nov 2026 |
| Story progress | First two missions completed | A contributor completed the first two missions in a 45-minute session at about 2 fps (RTX 4070 SUPER; reported, not measured from logs). All cutscenes play in full. On Linux (Proton, RX 9070 XT), a 23-minute run got past the prologue into chapter 1. | 25 Nov 2026 |
| 30 fps | Not yet | About 16 fps, or about 62 ms a frame, against the 33.3 ms target (RTX 5090, 3840x2160 output rendered at 2560x1440, diner scene). | 28 Nov 2026 |
| Stable | In progress | With the default settings, batch 5's test runs had no GPU driver reset and no device loss. The 8-9 s stall when entering the world, seen in 5 of 5 runs early in batch 5, did not come back in the 47 launches checked after raw indirect records began to be checked. The game can still crash when Windows runs out of memory commit, and visual faults still vary from run to run (see Known issues). | 28 Nov 2026 |

## Performance

![At a glance: about 16 fps in the diner scene (15.5-17.0, frame-weighted, two runs), 24.6 s from launch to the first world frame (was 26.7 s), 0 one-frame dark flashes in the diner (was 12-19 per run), 2.9 GB of GPU buffer memory after 180 s (was 4.5 GB)](docs/images/stats.svg)

| Measure (RTX 5090, 3840x2160 output rendered at 2560x1440) | Now | Goal |
|---|---|---|
| Frame rate, diner scene, 20-80 s after the world appears (frame-weighted, two runs) | **15.5-17.0 fps** | 30+ fps |
| 99th-percentile frame in that minute (median of 5-second windows) | 174-190 ms | |
| Frame rate, older measure that reads higher (110 s runs; 180 s and 460 s runs) | 21.6-22.4; 25.8-26.0 fps | |
| CPU time to prepare a frame | 15.7-21.2 ms | under the GPU's time |
| Refused GPU pipelines | 1 | 0 |
| Launch to first world frame | 23.1-24.6 s | |
| Stall when entering the world | none in 47 launches; worst frame of a run 771-832 ms | no hitches |
| Frames over 250 ms in the world | 3-6 per 110 s run | none |
| One-frame dark flashes in the diner | 0 (was 12-19 per run) | none |
| GPU buffer memory after 180 s | 2.9 GB (was 4.5 GB) | |

The first two rows come from the latest quiet base pair of batch 5 (Part AC, runs 04_s0 and 07_s0b), measured the way later tests are: frames over seconds in the minute from 20 to 80 s after the world appears, in the diner scene, at the game's 3840x2160 output (the game renders at 2560x1440 and upscales it itself), with the GPU cost diagnostic off. In those runs a descriptor table profiler and a machine-load log were on, and other programs used 5.6-8.2 cores. The scene alone moves the frame rate by about 1.5 fps, so treat differences under 2 fps as noise. The other figures come from earlier batch 5 runs, with the switches the launcher turned on at the time (the changes kept later in batch 5, below, came after them), each from one or two pairs of runs: the 110-second figures from two back-to-back loading pairs, the 180-second figure from the `CARD_BLOCK_REUSE` pair, and the 460-second figure from a CPU test launch. Their frame rate is the median of 5-second windows over the second half of a run's frames in the world, an older measure that reads higher (24.3 against 18.6 fps in one run). Builds were suspended in every run, but other programs' CPU use was logged only from Part AC on. Some diagnostic logging was on in every run.

![Where a frame goes: game passes 22.8 ms, El1xr GPU work 7.0 ms, untimed 3.8 ms, GPU idle 6.2 ms, against the 33.3 ms line for 30 fps](docs/images/frame-budget.svg)

The last GPU timing profile, taken before batch 3, put a settled frame at about 40 ms, of which the game's own rendering passes need 22.8 ms. In batch 5, DLSS upscaling a 2561x1440 render to 3840x2160 ran at 21.8-22.0 fps, the same as the game's own upscaler, which renders 2560x1440 (20.1-22.2 fps). Both render about the same number of pixels, so this comparison does not show whether the CPU or the GPU limits the frame, and rendering the full 3840x2160 does not run today (see Known issues). Most of batch 5's kept changes cut CPU time per frame. These frame rates use the older measure, which reads higher.

![Batch 5: with the loading bundle, launch to the first world frame went from 26.2-26.7 s to 23.1-24.6 s; with TABLE_NULL_ONCE, one-frame dark flashes in the diner went from 12-19 per run to 0; with HEAP_WARM, the first world frame took 614-702 ms instead of 781-1048 ms](docs/images/load-times.svg)

Batch 5 kept these changes, now on by default in the launcher. The switches of batches 3 and 4 stay on. Frame rates measured for single switches in batch 5 came from one pair of runs each and do not hold up under the stricter measure used since (two pairs, a fixed scene window, differences under 2 fps treated as noise), so none is given here.

- **Faster loading** (`VICTORY_TEXTURE_HEAPS=1`, `VICTORY_TEXTURE_BLOCK_THREAD=1`, `VICTORY_DSTORAGE_STAGING_MB=256`, `VICTORY_DSTORAGE_POLL_WAIT=1`, `VICTORY_BAKE_STAGE_ALL=1`): streamed textures share large memory blocks made on a thread of their own, up to 256 MiB of DirectStorage reads are in flight instead of 32, the game's poll for finished disk reads returns as soon as they finish, and bake passes are staged together while loading. In two quiet pairs, launch to the first world frame went from 26.7 to 24.6 s and from 26.2 to 23.1 s.
- **Diner flicker fixed** (`VICTORY_TABLE_NULL_ONCE=1`): in the diner, the background went dark for one frame about every 2 s, 12-19 times per run. A descriptor table emptied a texture's slot each time that texture's prepare work was pruned; now a slot is emptied at most once. With the switch on, no such frame came in a 110-second run or in two 18-second test segments, at no measured cost.
- **No more stall at world entry** (`VICTORY_RAW_CHECK=2`): indirect draw records written by the game's shaders are checked before they run. Early in batch 5 every run froze for 8.2-9.0 s about 4 s after entering the world (5 of 5); none of the 47 launches checked after this change stalled.
- **Less CPU time per frame**:
  - `VICTORY_SKIP_WC_BACK=1`: large shader writes to write-combining memory stay on the card instead of being copied back.
  - `VICTORY_CARD_BLOCK_REUSE=1`: GPU memory pieces are zeroed and reused instead of allocated again. After 180 s, GPU buffer memory was 2.9 GB instead of 4.5 GB.
  - `VICTORY_SEND_THREAD=1` and `VICTORY_CARD_RECORD_SEND=1`: command lists are sent, and GPU sync lists recorded, on a thread of their own. Sending time on the frame thread went from 1.56 to 0.11 ms.
  - `VICTORY_FLUSH_BESIDE=1`, `VICTORY_RESET_ASIDE=1`, `VICTORY_COPIED_SHARED=1`, `VICTORY_TEXTURE_HASH_BEHIND=1`, `VICTORY_RESULT_RING=1`, and `VICTORY_WIDE_WAKE_ONE=1` with `VICTORY_WAIT_SPIN=50`: smaller cuts to the CPU work of each frame.
- **Faster world entry** (`VICTORY_HEAP_WARM=1`): the host copies of the game's view heaps are made on the loading screen, so the first world frame took 614 ms instead of 1048 ms (second pair; first pair 781 to 702 ms).
- **Cheaper ambient light** (`VICTORY_AMBIENT_ONCE=1`): the stand-in for the game's ambient lighting counts one bounce.

In the last parts of batch 5 (28 November) these changes were kept as well and are on in the launcher:

- **Prison window sill fixed** (`VICTORY_VIEW_REPOINT=1` with `VICTORY_STALE_PACKED=1`): texture views that an overlapping view had left out are made again as soon as the memory under them is mapped or written, instead of waiting for the texture sweep to find them. The sill was right from the first prison frame in 2 of 2 runs; without the pair it was wrong for the first 2-5 s of the shot in 3 of 5 recent runs. The darker sill later in the shot is the game's own lighting.
- **World bake stalls gone** (`VICTORY_BAKE_WORLD_OWN=1`): in the world, a face or skin bake draw makes only the textures it reads. In its run the bake watch flagged 0 stalls in the world, against 93 and 98 in the two base runs.
- **No refused pipelines** (`VICTORY_HEAP_VIEW_ADDRESS=1`, `VICTORY_MASK_ELSEWHERE=1`, `VICTORY_VOLUMETRICS_WIDE=2`): the shadow-ray and water volumetrics shaders that were refused now translate. In a prewarmed diner run no pipeline was refused, in play or ahead of it (1 and 6-7 in the base runs), and the pictures were clean. Underwater scenes have not been checked with them yet.
- **Less memory** (`VICTORY_HEAP_POOL_TRIM=1`, `VICTORY_DROP_DXIL_AHEAD=1`, `VICTORY_TRIM_IDLE_RINGS=1`), each turned on in turn in one diner launch: empty heap pool blocks are given back (832 MB released, process memory 0.72 GB lower), translated shader code is dropped from memory after translate-ahead too (585 MB to 0), and idle upload and staging rings are trimmed (process memory 0.99 GB lower). No new slow frames.
- **Also on, with no measured effect on frame rate:** the streaming set (`VICTORY_SWEEP_FAST=1`, `VICTORY_PLACED_FIRST_MIP_ARRAY=1`, `VICTORY_POOL_FENCE_REST=1`), faster descriptor tables (`VICTORY_TABLE_FAST_ALLOC=1`, `VICTORY_TABLE_CBV_FAST=1`), indirect draw budgets in the card's memory (`VICTORY_BUDGET_ON_CARD=1`), mesh pipelines made from programs translated together (`VICTORY_MESH_LINK=1`), wave shaders translated under a lock (`VICTORY_WIDE_LOCK=1`), clean checks without a lock (`VICTORY_CLEAN_LOCKFREE=1`) and fixed-size detiling copies (`VICTORY_DETILE_FIXED_RUNS=1`).

Upscaling to 3840x2160 output no longer crashes: three upscaling launches ran with no divide by zero (0xc0000094). DLSS upscaling looks sharp but adds no frame rate over the game's own upscaler, which renders the same 2560x1440. DLSS frame generation (`-FrameGen`, or Frame generation = dlss in the F9 menu) presents about two frames for each real one; it stays off by default until generated frames have been checked by eye. Batch 5 also dropped switches that broke something, among them `PIPELINE_PIECES` (black screen) and `GUARD_PUBLISH_TRY` (a crash). The game's ray-tracing builder works when turned on but runs at 0.6-1.1 fps, so it stays off.

### Long run

Measured: 15 min 00 s on RTX 5090 + Ryzen 9 9950X3D, 3840x2160 output, the title's own upscale, launcher defaults with overrides, build ee99ef6f.

| Average | 1% low | 0.1% low | Median frame | 99th percentile frame |
| --- | --- | --- | --- | --- |
| 20.1 fps | 5.8 fps | 1.9 fps | 46.5 ms | 106.5 ms |

| Frames over | 50 ms | 100 ms | 250 ms |
| --- | --- | --- | --- |
| Per minute | 450.66 | 14.53 | 0.73 |
| In the run | 6760 | 218 | 11 |

Boot to the first world frame took 37.1 s. Refused pipelines: 1. Driver resets during the run: 0.

Computed by `tools/dev.py report` from the run's log (18068 frames from the first world frame on, loading included). The 1% and 0.1% lows are the average frame rate of the slowest 1% and 0.1% of frames.

This is one 15-minute run, and it measures stability and memory more than frame rate in play: it started in the diner and, with no input, stood at the prison window from the second minute on. For its first 9 minutes another program's test used about 11 CPU cores; minutes 10 to 15, without it, ran at 20.6-25.0 fps with a 99th-percentile frame of 64-81 ms. The game's memory grew by 6.9 GB in the first 5 minutes and then stayed flat (91 MB more over the last 10). The diner figures above remain the frame-rate headline until a clean long run in play replaces them.

### Test machine

| Part | Model |
|---|---|
| GPU | NVIDIA GeForce RTX 5090, 32 GB, driver 621.24 |
| CPU | AMD Ryzen 9 9950X3D, 16 cores / 32 threads |
| Memory | 64 GB DDR5-6000 |
| Page file | 64 GB (commit limit 142 GB) |
| Motherboard | MSI PRO B650-P WIFI |
| Storage | NVMe SSDs (Samsung 990 EVO Plus) |
| Operating system | Windows 11 (build 26200) |
| Game | GTA VI for Xbox Series, build 1.0.2.1 (your own copy) |

All current figures come from this machine. Older figures in this README were measured on an RTX 4070 SUPER (Windows) or an RX 9070 XT (Linux), and each one says so.

## How it works

![How it works: the game's x86-64 code runs natively on the CPU; console system calls go to the HLE kernel on Windows; D3D12.X commands are rebuilt as host Direct3D 12; RDNA 2 shaders are translated to DXIL and cached](docs/images/how-it-works.svg)

- **Game code** is loaded and run as is. The Xbox Series and a Windows PC share the x86-64 instruction set, so no instruction is emulated.
- **System calls** to the console kernel and GDK libraries are served by El1xr's high-level emulation (HLE) on top of Windows: memory, threads, files and system services.
- **Disk reads**: the game's DirectStorage requests are served by El1xr's own worker threads, with up to 256 MiB in flight. Streamed textures are placed in shared memory blocks: about 115,000 textures in 116 blocks in a typical run.
- **Graphics**: the console's Direct3D 12.X command lists, memory and resources are rebuilt as standard Direct3D 12 on your GPU. Command lists are sent from a thread of their own, so the game's frame thread does less of that work.
- **Descriptor heaps**: the game addresses up to 1,245,184 descriptor slots (its table of texture and buffer views). El1xr mirrors them into one host heap of about 1,000,000 slots, shared with its own views, and makes the host copies on the loading screen. Fitting the rest is still open (see Known issues).
- **Shaders** compiled for the console's RDNA 2 GPU are translated to DXIL. All but 6 of the game's 26,148 shader programs translate, and each translation is cached on disk. `dev.py prewarm` builds the game's 25,751 GPU pipelines ahead of a run, so they are not compiled during play.

## Run it

You need your own copy of the game, Windows 10 or 11, a GPU with Shader Model 6.6 and mesh shaders, and Rust.

```powershell
tools\lancer_victory.ps1 -GameDir <game folder> -Precompile -Warm   # first launch
tools\lancer_victory.ps1 -GameDir <game folder>                     # after that
```

The first launch builds El1xr and translates the game's shaders before the game starts. The [quick start](docs/running-gta6.md#quick-start-el1xr-november-2026) lists every step, the 64 GB page file included.

The full guide (install, settings, troubleshooting) is in [docs/running-gta6.md](docs/running-gta6.md).

> [!IMPORTANT]
> This repository contains no game files, keys or executables, and does not explain how to get them.

<details>
<summary>Developer commands</summary>

```powershell
python tools/dev.py build      # release build
python tools/dev.py prewarm    # translate all shaders offline (about 45 s)
python tools/dev.py bench --quiet --seconds 200   # measured game run
python tools/dev.py gate       # every test, fails on any warning
```

</details>

## Known issues

- **Skin can turn black.** In some runs a character's skin, most often in the diner, turns solid black for a few seconds and then comes back ([#35](https://github.com/kylepelham/El1xr/issues/35)).
- **Dark squares over a window.** In the opening cutscene, about 44 s in, stair-stepped dark squares cover the window behind Jason. Batch 5 ruled out two suspected causes; the search goes on.
- **Descriptor heap limit.** The game addresses up to 1,245,184 descriptor slots, but the host heap on the RTX 5090 holds about 1,000,000. In batch 5 runs, 313,000-504,000 of the game's live views sat past the part the host heap can hold. No way of fitting them has been kept yet.
- **The phone screen shows no picture** in the diner's table shot: the cracked glass is drawn, but the screen under it stays dark ([#115](https://github.com/kylepelham/El1xr/issues/115)).
- **Photo inspect is black.** In the prison cell, looking at the photo up close (LT to zoom) shows a black screen ([#337](https://github.com/kylepelham/El1xr/issues/337)). Under investigation.
- **High memory use.** The game process peaks at 33-35 GB. With too small a page file, it crashes when Windows runs out of memory commit. The test PC runs with a 64 GB page file.
- **Native 4K rendering runs out of memory.** Rendering the full 3840x2160 (scale 1.0), instead of the game's own upscale from 2560x1440, runs out of the game's memory today. It is being worked on ([#317](https://github.com/kylepelham/El1xr/issues/317)).
- **Slow streaming.** After entering the world it takes about 72 s for every asset to arrive, with pop-in meanwhile.
- **The frame waits on the CPU.** Preparing and sending a frame takes 15.7-21.2 ms of CPU time.
- **Ray-traced lighting is off.** The game builds its ray-tracing structures in software; that builder works but runs at 0.6-1.1 fps, so it stays off.
- **One reference machine.** Current figures are from the RTX 5090 above. Other GPUs have not been measured with the current build.

## What's next

The target is a steady 30 fps at 3840x2160 output (rendered at 2560x1440 by the game's own upscaler) on the RTX 5090, then no hitches and no visual faults. Each new change is off by default until quiet test runs prove it.

- **Less CPU time per frame**: the frame is CPU-bound, so the next batches keep moving submission and texture-check work off the frame thread.
- **The window squares**, **skin that turns black** ([#35](https://github.com/kylepelham/El1xr/issues/35)) and **the black photo inspect** ([#337](https://github.com/kylepelham/El1xr/issues/337)).
- **The descriptor heap**: fitting the game's 1,245,184 slots into the host heap.
- **Hardware ray tracing on the RT cores**, which would bring back ray-traced lighting.
- **DLSS frame generation by default**, once its generated frames have been checked by eye.

## In numbers

| Figure | What |
|---|---|
| 4000+ tests passing | Rust crates (`cargo test`) and Python tools (`pytest`), run by `dev.py gate` |
| 26,148 shader programs | translated from RDNA 2 to DXIL and cached on disk; 6 do not translate yet |
| 25,751 GPU pipelines | built ahead of play by `dev.py prewarm` |
| 1 refused pipeline | on the RTX 5090, in the latest runs |

## Contributing

Issues and pull requests are welcome. Run `python tools/dev.py gate` before you open a pull request. The rules are in [CONTRIBUTING.md](CONTRIBUTING.md). Questions and test reports go to Bone/Nevaa on Discord: **bonemeld**.

## Credits

- **El1xr**: Bone/Nevaa.
- **VIctory**: Marvisak and its contributors ([VIctory](https://github.com/Marvisak/VIctory), GPL-3.0 or later), and the authors of the forks it was assembled from, including Neptune (VIctory Edit.) by Traffic & zm0kie.
- **AnyXboxX**: Looper_Salty and its contributors, the project El1xr was forked from.
- **The VIctory forks we learned from and ported from**, among them fxceless/victory-fork, Peppacodes, Belobug, stellarr-studio/kelvaroq, uiliannn/VItoriaBr, DoubleGhosty/cool_fox, avatarmanz, 3cvil/M1LK, trustno1-coder, TaynanGT/Vice-Tay, Linox-IDK/LNX-victory, readmet3xt-lab/foxhound, RipcuBAN/victory-fork and Kemerd/VIctory-NVIDIA-RT.
- Every component and author, change by change, is credited in [THIRD_PARTY.md](THIRD_PARTY.md). The project's earlier history is in [docs/history.md](docs/history.md).

## License

El1xr is distributed under the [GNU GPL 3.0 or later](LICENSE). Third-party parts keep their own license: the `Task` module of libHttpClient (MIT, `runtime/third_party/libhttpclient-task`) and the RDNA 2 tables generated from LLVM's public encoding tests (Apache 2.0 with LLVM exception, `PrototypeScarlett/emu/rdna2_ops.py` and `rdna2_shapes.py`).
