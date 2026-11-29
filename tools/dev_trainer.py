"""`trainer state:` lines (VICTORY_TRAINER_SCRIPT's `state` action) read back as data, and a trainer script
made from one, so "go back to where this run was" is one step.

The game writes one line per read (see `crates/victory-gpu/src/modmenu/script.rs`, `State::line`):

    trainer state: at_s=42.5 launch_s=75.0 pos=-1293.00,399.80,1.90 heading=?(needs:heading-getter) time=22:30
    paused=1 weather=CLEAR health=130/130 armor=?(needs:...) wanted=0 ... camera=?(needs:camera-getter)

`key=value` words; a field the trainer cannot read yet is `?(needs:<what it needs>)`. `parse_state` turns one into
a dict: numbers as numbers, `pos`-like fields as `[x, y, z]`, `health` as `[now, max]`, `paused`/`invincible` as
booleans, unknown fields as `None` with what they need under `"needs"`.
"""

from __future__ import annotations

import re
from pathlib import Path

VAR = "VICTORY_TRAINER_SCRIPT"
STATE_RE = re.compile(r"trainer state: (.*?)\s*$")
ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
NEEDS_RE = re.compile(r"^\?\(needs:([^)]*)\)$")
XYZ = ("pos", "vehicle_pos", "spawned_pos", "camera")
FLAGS = ("paused", "invincible")
NUMBERS = ("at_s", "launch_s", "heading", "armor", "wanted")


def _xyz(v: str) -> list[float]:
    parts = [float(p) for p in v.split(",")]
    if len(parts) != 3:
        raise ValueError(f"{v}: want x,y,z")
    return parts


def parse_state(line: str) -> dict:
    """One `trainer state:` line as a dict; ValueError when the line has none."""
    m = STATE_RE.search(ANSI_RE.sub("", line))
    if not m:
        raise ValueError("no 'trainer state:' in the line")
    out: dict = {"needs": {}}
    for word in m.group(1).split():
        key, sep, value = word.partition("=")
        if not sep:
            continue
        needs = NEEDS_RE.match(value)
        if needs:
            out[key] = None
            out["needs"][key] = needs.group(1)
        elif key in XYZ and value != "none":
            out[key] = _xyz(value)
        elif key == "health":
            now, _, most = value.partition("/")
            out[key] = [int(now), int(most)]
        elif key in FLAGS:
            out[key] = value == "1"
        elif key in NUMBERS:
            out[key] = float(value) if "." in value else int(value)
        elif value == "none":
            out[key] = None
        else:
            out[key] = value
    return out


def states(text: str) -> list[dict]:
    """Every `trainer state:` line of a log, in order."""
    return [parse_state(line) for line in text.splitlines() if "trainer state: " in line]


def pick(found: list[dict], at_s: float | None = None) -> dict:
    """The latest state, or the one nearest `at_s` (world seconds); ValueError when there is none."""
    if not found:
        raise ValueError("no 'trainer state:' line in the log (run with a script that has 'state')")
    if at_s is None:
        return found[-1]
    timed = [s for s in found if isinstance(s.get("at_s"), (int, float))]
    if not timed:
        raise ValueError("no 'trainer state:' line after world entry (at_s is unknown in every one)")
    return min(timed, key=lambda s: abs(s["at_s"] - at_s))


def state_from_log(path: Path, at_s: float | None = None) -> dict:
    return pick(states(Path(path).read_text(encoding="utf-8", errors="replace")), at_s)


def split_ref(ref: str) -> tuple[Path, float | None]:
    """`<log>[@<at_s>]` (a drive letter's colon is no `@`)."""
    head, sep, tail = ref.rpartition("@")
    if sep and head:
        try:
            return Path(head), float(tail.rstrip("s"))
        except ValueError:
            pass
    return Path(ref), None


def _num(v: float) -> str:
    return f"{v:.2f}".rstrip("0").rstrip(".") if v != int(v) else str(int(v))


def script_from_state(state: dict, at: float = 5.0) -> str:
    """A trainer script that sets what the state read back: position (and heading when known), time of day with the
    clock paused or running as it was, and weather. ValueError when the state has no position."""
    pos = state.get("pos")
    if not pos:
        raise ValueError(f"the state has no position (needs: {state.get('needs', {}).get('pos', '?')})")
    when = f"@{_num(at)}"
    tp = ",".join(f"{v:.2f}" for v in pos)
    if isinstance(state.get("heading"), (int, float)):
        tp += f",{_num(state['heading'])}"
    steps = [f"teleport={tp}{when}"]
    if state.get("time"):
        steps.append(f"time={state['time']}{when}")
        if not state.get("paused"):
            steps.append(f"freeze=0{when}")
    if state.get("weather"):
        steps.append(f"weather={state['weather']}{when}")
    steps.append(f"state{when}")
    return ";".join(steps)


def spots_file() -> Path:
    """The game's spots file (`crates/victory-gpu/src/modmenu/spot.rs`): VICTORY_TRAINER_SPOTS_FILE, else
    %LOCALAPPDATA%\\victory\\spots.txt."""
    import os

    override = os.environ.get("VICTORY_TRAINER_SPOTS_FILE")
    if override:
        return Path(override)
    return Path(os.environ.get("LOCALAPPDATA", "")) / "victory" / "spots.txt"


def pick_spot(ref: str, text: str | None) -> str:
    """`--spot`'s value as one spot line: a line as written (`spot: pos=...` or `pos=...`), or the number of a
    line in the spots file's text (1 the first, -1 or `last` the latest). ValueError when there is none."""
    ref = ref.strip()
    if "pos=" in ref:
        line = ref
    else:
        n = -1 if ref.lower() == "last" else int(ref)
        found = [ln.strip() for ln in (text or "").splitlines() if ln.strip().startswith("spot:")]
        if n == 0 or abs(n) > len(found):
            raise ValueError(f"spot {ref}: the spots file holds {len(found)} spots (1 the first, -1 the latest)")
        line = found[n - 1 if n > 0 else n]
    line = line.split("spot:", 1)[1].strip() if "spot:" in line else line
    if ";" in line or "@" in line:
        raise ValueError(f"{line}: a spot line has no ';' or '@'")
    return line


def spot_script(ref: str, text: str | None, at: float = 5.0) -> str:
    """The trainer script that goes back to a spot (teleport and heading; the camera is not set), then reads
    the state back."""
    return f"spot={pick_spot(ref, text)}@{_num(at)};state@{_num(at + 3)}"


def join_scripts(*scripts: str | None) -> str:
    return ";".join(s.strip().strip(";") for s in scripts if s and s.strip().strip(";"))
