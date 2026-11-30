> Français : [jour-j.md](fr/jour-j.md)

# First launch of a console executable

This page described the first-launch diagnosis of the earlier prototype: `tools/jour_j.py`, the Unicorn report (`scarlett.py --rapport`, `--lancer`), the native launcher `anyxboxx.exe` with TomBox's console DLLs, and the Windows imports native mode needed from the host. That prototype was removed on 2026-11-30 (#513) because nothing on the GTA VI path used it; the page and its tools are in git history before that change.

To run the game today, follow [running-gta6.md](running-gta6.md): `tools/lancer_victory.ps1` builds El1xr (VIctory, `third_party/victory`), translates the game's shaders and launches the title. Nothing from the game enters the repository: not the executable, not its shaders, not its data.
