"""`dev.py live "<cmd>"` (hotswap #457): one live console line straight to the running game (gpud's or `dev.py
serve`'s), beside the request queue, answered in about a second.

The game takes `<serve>/inbox/*.req` in name order (victory-gpu `serve.rs`); gpud's own requests are `NNNN.req`, so a
console line (`live-<ms>-<pid>.req`) never jumps ahead of one gpud already wrote. The game answers in `<same>.out`.
It needs `VICTORY_LIVE_CONSOLE=1` in the game (victory-gpu `live_console.rs`): read-only lines always; `--write`
lines (set, call) only outside a gpud measure.
"""

from __future__ import annotations

import os
import re
import time
from pathlib import Path

import dev_serve

WAIT_S = 10.0
ANSWER_RE = re.compile(r"^serve: request (\S+) console (.*?) (ok|failed)(?: \((.*))?$")


def request_line(cmd: str, write: bool) -> str:
    if dev_serve.UNSAFE_RE.search(cmd):
        raise ValueError("a control character in the line")
    cmd = " ".join(cmd.split())
    if not cmd:
        raise ValueError("give a console line: get, switches, peek, natives, counters; --write set/call")
    if cmd.startswith("write "):
        raise ValueError("pass --write instead of writing `write`")
    return f"console {'write ' if write else ''}{cmd}"


def parse_answer(text: str) -> tuple[bool, list[str]]:
    """(ok, answer lines) of a console `.out`: the first line carries `ok (` or `failed (`, the answer's further lines
    follow it, then `serve: request <id> done`."""
    lines = [line for line in text.splitlines() if not re.match(r"^serve: request \S+ done$", line)]
    if not lines:
        return False, ["no answer"]
    m = ANSWER_RE.match(lines[0])
    if m is None:
        return False, lines
    first = m.group(4) or ""
    rest = lines[1:]
    if rest and rest[-1].endswith(")"):
        rest[-1] = rest[-1][:-1]
    elif first.endswith(")"):
        first = first[:-1]
    return m.group(3) == "ok", [first, *rest] if first or rest else []


def ask(root: Path, cmd: str, write: bool, wait_s: float = WAIT_S) -> tuple[bool, list[str]]:
    inbox = root / "inbox"
    if not inbox.is_dir():
        return False, [f"no {inbox}: gpud (or dev.py serve) has not run"]
    if dev_serve.server_alive(root) is None:
        return False, ["no game is serving (gpud or dev.py serve is not running)"]
    rid = f"live-{int(time.time() * 1000)}-{os.getpid()}"
    dev_serve.write_whole(inbox / f"{rid}.req", request_line(cmd, write) + "\n")
    out = inbox / f"{rid}.out"
    end = time.monotonic() + wait_s
    while time.monotonic() < end:
        if out.exists():
            text = out.read_text(encoding="utf-8")
            out.unlink(missing_ok=True)
            return parse_answer(text)
        time.sleep(0.1)
    (inbox / f"{rid}.req").unlink(missing_ok=True)
    return False, [f"the game did not answer in {wait_s:.0f} s (between launches, or a request in hand)"]
