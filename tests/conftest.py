import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

# The live gpud (if one runs on this PC) owns the card: tests that take the gpu lock must not be refused by it.
os.environ["ANYXBOXX_GPUD_CHECK"] = "0"
# Un test qui passe par dev.py run_bench ne tue jamais les builds de la machine pour faire de la place
# en mémoire engagée (dev_throttle.make_room) : il n'en demande aucune.
os.environ["ANYXBOXX_GAME_COMMIT_GB"] = "0"
# Ni attente ni refus pour la RAM libre de la machine (dev_throttle.writer_phys_gb / game_phys_gb) :
# les tests qui les vérifient fixent leur seuil eux-mêmes.
os.environ["ANYXBOXX_WRITER_PHYS_GB"] = "0"
os.environ["ANYXBOXX_GAME_PHYS_GB"] = "0"
