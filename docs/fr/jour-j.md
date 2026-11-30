> English: [day-one.md](../day-one.md)

# Premier lancement d'un exécutable console

Cette page décrivait le diagnostic de premier lancement de l'ancien prototype : `tools/jour_j.py`, le rapport sous Unicorn (`scarlett.py --rapport`, `--lancer`), le lanceur natif `anyxboxx.exe` avec les DLL console de TomBox, et les imports Windows que le mode natif demandait à l'hôte. Ce prototype a été retiré le 2026-11-30 (#513), car rien sur le chemin de GTA VI ne s'en servait ; la page et ses outils restent dans l'historique git avant ce changement.

Pour lancer le jeu aujourd'hui, suivez [lancer-gta6.md](lancer-gta6.md) : `tools/lancer_victory.ps1` compile El1xr (VIctory, `third_party/victory`), traduit les shaders du jeu et lance le titre. Rien du jeu n'entre dans le dépôt : ni l'exécutable, ni ses shaders, ni ses données.
