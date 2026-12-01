"""`dev.py gpud --prewarm` (memcut #190, off by default): translate a launch's shaders before the launch.

The shader cache key (`victory-gpu`'s `shader_cache::build`) is the translator's source hash plus every switch it
reads. On exp/train it changed 32 times in 36 hours (2026-11-29 20:00 to 11-30 23:00), 29 of them by real code
(default-off switches mostly), so every gpud launch on a new train build, and every session with a shader-key
`--restart` switch, met about 19,200 cache misses: 4,000+ translations in 5 s, 65-92 s of translator time per
20 s segment, slow frames and long boots that wreck the launch's numbers. A key that skips the source hash for
"output unchanged" builds cannot be proven safe (a default-off switch's code changes the source; only translating
shows whether the output changed), so this moves the translation instead: before a launch whose build and
switches it has not warmed yet, gpud runs the launcher's translation-only warm-up (`dev.py prewarm`'s command:
`-Precompile -NoGame -WarmNoPipelines`, every core, no device on the card) with the launch's own overrides, so the
game finds every shipped shader under the key it uses. A cold warm-up takes 45-56 s; a warm one 2-11 s (all
hits), and gpud remembers what it warmed so it runs once per build and switch set. Same cache, same key: a stale
entry cannot be served.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

import dev_prewarm

# Launch overrides that are per launch and not read by the translator (serve's inbox, trainer and pad scripts).
# A launch that names its own cache folder (hitchfree's cold-cache boots: VICTORY_CACHE_DIR=...victory-cold...)
# wants that cache as it is: it is never warmed.
OWN_CACHE = "VICTORY_CACHE_DIR"
VOLATILE = ("VICTORY_SERVE_DIR", "VICTORY_TRAINER_SCRIPT", "VICTORY_PAD_SCRIPT")


def signature(bin_name: str, overrides: dict[str, str]) -> str:
    """What decides the launch's shader key from outside: the build snapshot and its switch values."""
    kept = {k: v for k, v in sorted(overrides.items()) if k not in VOLATILE}
    text = json.dumps([bin_name, kept], sort_keys=True)
    return hashlib.blake2b(text.encode("utf-8"), digest_size=12).hexdigest()


class Warmed:
    """The signatures gpud warmed in this run (a gpud restart warms each once more: 2-11 s when warm)."""

    def __init__(self) -> None:
        self.done: set[str] = set()

    def needs(self, sig: str) -> bool:
        return sig not in self.done

    def mark(self, sig: str) -> None:
        self.done.add(sig)


def warm_line(launch: int, counts: dict[str, int], ok: bool, secs: float, log: Path) -> str:
    return (f"DEV gpud: prewarm before launch {launch} {'ok' if ok else 'FAILED'}: {counts['shaders']} shaders, "
            f"{counts['translated']} translated now, {counts['hits']} from the cache, {secs:.0f} s; log {log}")


def before_launch(dev, warmed: Warmed, launch: int, bin_name: str, launcher: Path, profile: str,
                  overrides: dict[str, str], game_dir_arg: str | None, unmute: bool, out, clock) -> dict | None:
    """Runs the translation-only warm-up for this launch unless `warmed` has its signature. Call it with
    CARGO_TARGET_DIR on the launch's snapshot (as the launch itself runs). None when skipped; else the counts."""
    sig = signature(bin_name, overrides)
    if OWN_CACHE in overrides or not warmed.needs(sig):
        return None
    game_dir = dev.resolve_game_dir(game_dir_arg)
    keyed, mute = dev.apply_mute_default({k: v for k, v in overrides.items() if k not in VOLATILE}, unmute)
    cmd = dev.prewarm_command(game_dir, keyed, mute, False, False, 0, profile=profile, skip_build=True,
                              launcher=launcher)
    log = dev.DEV_DIR / f"gpud_{launch}_prewarm.log"
    t0 = clock()
    ok, outputs = dev.run_logged_steps([("prewarm", cmd, dev.REPO_ROOT)], log)
    text = outputs.get("prewarm", "")
    counts = dev_prewarm.parse_summary(text)
    ok = ok and counts["shaders"] > 0 and not dev_prewarm.device_made(text)
    secs = clock() - t0
    out(warm_line(launch, counts, ok, secs, log))
    if ok:
        warmed.mark(sig)
    return {**counts, "ok": ok, "secs": round(secs, 1), "log": str(log)}
