# AGENTS.md — El1xr

Guide for AI coding agents and contributors working in this repository. Human contribution rules (fork, pull request, review) are in [CONTRIBUTING.md](CONTRIBUTING.md). Issues, pull requests and commit messages are written in English.

## What the project is

El1xr (Bone/Nevaa) is a fork of [AnyXboxX](https://github.com/LooperSalty/AnyXboxX), built on VIctory; credits are in the README and [THIRD_PARTY.md](THIRD_PARTY.md). Folder, crate, binary, exported symbol and environment variable names still say `anyxboxx`/`ANYXBOXX_*`: keep them as they are until a dedicated rename changes them.

El1xr is a GPL-3.0-or-later project that runs the Xbox Series version of GTA VI on Windows on top of VIctory (`third_party/victory`): the game's x86-64 code runs natively, its console system calls and libraries (`xgameruntime`, `xmem`, `d3d12_xs`, `XCRDAPI`...) are served by VIctory's HLE modules, its Direct3D 12.X commands are rebuilt as host Direct3D 12, and its RDNA 2 shaders are translated to DXIL. It ships no game content.

The earlier prototype (the Python and Unicorn emulator `PrototypeScarlett/`, the C++ runtime `runtime/`, the `rust/` workspace, and the TomBox, Leonida and Xbox2Windows copies under `third_party/`) was removed on 2026-11-30 (#513) because nothing on the GTA VI path used it. It stays in git history.

## Layout

| Path | Content |
| --- | --- |
| `third_party/victory/` | Copy of [VIctory](https://github.com/Marvisak/VIctory) (GPL-3.0-or-later) on the Neptune (VIctory Edit.) 2026-11-25c base, as assembled for GTA VI (see [THIRD_PARTY.md](THIRD_PARTY.md)), built and launched by `tools/lancer_victory.ps1`. Its own Cargo workspace; its `docs/asset-policy.md` applies too. Our own code now, with no upstream: nothing is synced or pinned, and it builds even if every repository it came from is gone. See rule 10 for taking changes from elsewhere. |
| `apps/el1xr-launcher/` | The El1xr launcher app (Rust, GPUI): a window that sets up the PC, picks a preset, ray tracing, DLSS and frame generation, and starts the game through `tools/lancer_victory.ps1`. Its own Cargo workspace (not in the gate); CI-checked by `.github/workflows/launcher.yml`; shipped by `.github/workflows/release.yml`. |
| `tools/` | The VIctory launcher `lancer_victory.ps1`; the developer tool `dev.py` and its `dev_*.py` modules (build, test, gate, gpud, measured runs, prewarm, reports); the VIctory log summary `resume_journal_victory.py`; the Xbox compiler probe `sonde_compilateur_xbox.py`; the fork watcher `scout_ecosystem.py` |
| `site/` | GitHub Pages site, published as is by `.github/workflows/pages.yml` |
| `tests/` | pytest suite for the tools (the README table holds the gate's test count, cargo test plus pytest) |
| `docs/` | Research notes and logs, in English. `docs/fr/` holds the French version of each document (same tree). `docs/i18n/` holds the 8 README translations. |

## Setup and commands

Windows x64, Python 3.12, Rust stable (MSVC).

```powershell
py -3.12 -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements-dev.txt
python tools/dev.py build      # release build of VIctory
python tools/dev.py gate       # cargo test, pytest and VIctory's asset policy; fails on any warning
```

- Lint used by the maintainers: `python -m ruff check --select W605,F,E9 tests tools` (`third_party/` is not linted).
- VIctory's asset policy on its copy: `cargo xtask policy`, run from `third_party/victory` (CI job `politique VIctory`).

## Rules

1. **No protected content in the repository.** Never add game files, console or SDK files, keys, dumps, extracted assets or shaders, or commercial executables (executables, DLLs, `.rpf` archives, textures, sounds, saves), not even partial ones or in tests. Byte-pattern signatures are allowed to locate functions or data in the game executable: short patterns written by us, with masks, plus the per-build offsets of the functions we hook (under names we choose) and the build identity (hash of the executable, CodeView GUID/age). The game's own code (sections, routines, decompiled or disassembled code beyond those signatures) stays forbidden. The only possible exception is a proprietary constant table without which a format cannot be decoded and that cannot be recomputed (like VIctory's BCPack tables): it is added only by the maintainer's decision, named in the exceptions register of [THIRD_PARTY.md](THIRD_PARTY.md), and the repository licence does not cover it. Everything else (assets, extracted shaders, textures, sounds, archives, saves, dumps, keys, executables) stays forbidden. Model: VIctory's `docs/asset-policy.md`. Running and analysing your own copy of the executable and of the game build is allowed and encouraged: launch it (through `tools/lancer_victory.ps1`), measure it, debug it, analyse it statically and dynamically, and use what you learn to steer your pull requests. Build test inputs from source, in the tests themselves.
2. **Sources.** Implementation follows public sources: AMD's RDNA 2 ISA documentation (where to read it, and how to label RDNA 3, LLVM or Mesa evidence: [docs/research/rdna2-sources.md](docs/research/rdna2-sources.md)), Microsoft Learn (GDK, Win32, D3D12), LLVM's tests, and open-source code under a compatible licence, credited in [THIRD_PARTY.md](THIRD_PARTY.md), plus what you measure by running your own copy of the game. The limit: no game code, assets or extracted files in the repository; the only game-derived data allowed are the byte-pattern signatures, per-build offsets and build identity of rule 1, and the registered exceptions. Measurements and findings drawn from running the game (summarised logs, counts, technical identifiers such as shader hashes or pass names, test results) may be cited in pull requests and in the docs; say how each was obtained (measured, read statically, assumed).
3. **No fake success.** An unimplemented function returns `E_NOTIMPL` (or the console's error) and is logged; an untranslated instruction raises an error that names it.
4. **Verify against an oracle.** Decoder changes are checked against LLVM's public encoding tests; a shader translation change comes with a `victory-shader` test that pins its output; an in-game change is judged by OFF/ON runs, with numbers from the log and the pictures checked.
5. **Tests with every change.** New behaviour comes with a test that fails without it.
6. **README in 9 languages.** `README.md` (English) and `docs/i18n/README.*.md` must stay in sync: same table rows, same test count (the tests `dev.py gate` passes, cargo test plus pytest, written as a hundred such as `3900+`: the count rounded down, or one hundred below it, so routine test additions leave the READMEs alone; `tests/test_readme_sync.py` checks the rows and, since pytest only sees its own share, a floor), same images. Image text is in English.
7. **Git**: `main` is protected; work on a branch and open a pull request; CI (`.github/workflows/tests.yml`) must pass. Commit messages: `type: description` (`feat`, `fix`, `docs`, `test`, `refactor`, `chore`), written in English (older history is in French).
8. **Code style**: small focused files (under about 400 lines), small functions, explicit error handling, no hidden mutation of shared state, constants instead of magic numbers where it helps reading. `third_party/victory` is exempt (about 123,000 lines): it keeps its own style, and neither the 400-line rule nor ruff applies to it.
9. **The title runs unsandboxed.** VIctory runs the executable's code natively on the processor: only launch executables of known origin.
10. **Code taken from other repositories is committed as ours.** Nothing in the repository depends on another repository to build: no new submodules, no pinned forks. To take a change (a commit, a pull request, a fork's branch), commit it yourself (`git cherry-pick -Xsubtree=third_party/<project> <sha>` after fetching the repository, or a port by hand) and end the message with `Source: <repository> <PR or commit>` and `Co-authored-by: Name <email>` for its author. Add or update that repository's row in the sources table of [THIRD_PARTY.md](THIRD_PARTY.md). Its licence must be compatible (GPL-3.0 or more permissive).

## Where to start

Own a copy of the executable and of the build? Launch it with `tools/lancer_victory.ps1` ([docs/running-gta6.md](docs/running-gta6.md)); `python tools/dev.py` drives builds, tests and measured runs.

Open issues list what remains, each with a "done when" checklist.
