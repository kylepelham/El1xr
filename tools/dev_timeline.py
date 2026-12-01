"""A folded timeline request (gpudflip #503, round 10): a session request's `--seconds` / `--snaps-at` and its
VICTORY_PAD_SCRIPT / VICTORY_MENU_V2_DRIVE scripts, served inside a shared launch.

`dev_fold.fold` turns such a request into a live one when every other restart switch it differs in is Live and the
build has VICTORY_SERVE_PAD (Live): `req["timeline"] = {"pad", "drive", "seconds", "snaps_at"}` and
`VICTORY_SERVE_PAD=1` in its `set`. The Server (`dev_serve`), after the request's send and settle, sends `pad <script>`
and `drive <plan>` (the game starts both again at that moment), then holds the request `seconds` from then and asks
a snap at each `snaps_at` time counted from then; the PNGs land as `results/<id>/session-<t>s.png` (`session_snaps`,
the same as a session launch's). A save or a line logged only at boot still needs a launch of its own (`--at-boot`).
"""

from __future__ import annotations

import shutil
from pathlib import Path

PAD = "VICTORY_PAD_SCRIPT"
DRIVE = "VICTORY_MENU_V2_DRIVE"
SWITCH = "VICTORY_SERVE_PAD"
# A snap not written this long after it was asked is given up.
SNAP_WAIT_S = 30.0


def lines(spec: dict) -> list[str]:
    """The serve commands that start the request's scripts now."""
    out = []
    if spec.get("pad") is not None:
        out.append(f"pad {spec['pad']}")
    if spec.get("drive") is not None:
        out.append(f"drive {spec['drive']}")
    return out


def total_s(spec: dict) -> float:
    return max(float(spec.get("seconds") or 0), max(spec.get("snaps_at") or [0.0]) + 2.0)


class Timeline:
    def __init__(self, spec: dict, origin: float):
        self.spec = spec
        self.origin = origin
        self.todo = sorted(float(t) for t in spec.get("snaps_at") or [])
        self.asked: tuple[float, float] | None = None
        self.taken: dict[float, dict] = {}

    def saved(self, path: str, elapsed: float) -> None:
        if self.asked is not None:
            t, at = self.asked
            self.taken[t] = {"at_s": t, "took_at_s": round(at - self.origin, 1), "src": path}
            self.asked = None

    def step(self, elapsed: float, send) -> bool:
        """Asks the snap that is due (`send(["snap"])`); True once the request's time and snaps are done."""
        if self.asked is not None and elapsed - self.asked[1] > SNAP_WAIT_S:
            t, at = self.asked
            self.taken[t] = {"at_s": t, "took_at_s": round(at - self.origin, 1), "src": None,
                             "note": f"no snap written in {SNAP_WAIT_S:.0f} s"}
            self.asked = None
        if self.asked is None and self.todo and elapsed - self.origin >= self.todo[0]:
            self.asked = (self.todo.pop(0), elapsed)
            send(["snap"])
        return (self.asked is None and not self.todo
                and elapsed - self.origin >= float(self.spec.get("seconds") or 0))

    def answer(self, dest: Path) -> list[dict]:
        out = []
        for t in sorted(self.taken):
            got = dict(self.taken[t])
            src = got.pop("src")
            got["path"] = None
            if src and Path(src).is_file():
                dest.mkdir(parents=True, exist_ok=True)
                target = dest / f"session-{t:g}s.png"
                shutil.copy2(src, target)
                got["path"] = str(target)
            if got["took_at_s"] - t > 2.0:
                got["late_s"] = round(got["took_at_s"] - t, 1)
            out.append(got)
        return out
