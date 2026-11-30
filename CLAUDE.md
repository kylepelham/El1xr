# CLAUDE.md

@AGENTS.md

## For Claude Code

- Follow AGENTS.md: it holds the layout, commands and rules of this repository.
- Talk to the maintainer in French; code identifiers, README and image text stay in English, research notes in English in `docs/`, with the French version in `docs/fr/`; update both together.
- Before a pull request: run `python tools/dev.py gate` (cargo test, pytest and VIctory's asset policy; it fails on any warning) and the ruff check from AGENTS.md.
- When a README table row changes, update all 9 languages in the same commit.
- You may launch and analyse the build in the parent folder locally (run, measure, debug, static and dynamic analysis); never copy or commit its files into the repository. Only byte-pattern signatures, per-build offsets of hooked functions and the build identity may come from the executable, plus the maintainer-approved format tables listed in the exceptions register of THIRD_PARTY.md (model: VIctory's `docs/asset-policy.md`); never game code.
