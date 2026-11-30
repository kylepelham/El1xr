"""gpud folds a session request's Live restart switches into per-request sets, so requests that differ only in Live
switches share one launch (and one that keeps nothing at boot is served by the base session).

Measured 2026-11-30: most requests were session requests; ABAB arms of one switch (`--restart X=0`, `--restart
X=1`) each got a launch (~45-50 s of boot, settle and exit) even when the settings table makes X Live. Folding
moves X from the launch's restart set to the request's `set` (the serve loop sets it when it takes the request and
puts it back after), so both arms go to one launch, or to the running base session.

A request is folded only when it brings numbers of its own (`measure_s` or `abab`: the launch-wide session numbers
would mix both arms), is judged by its own PNG (snaps) or its own --grep window (2026-11-30 22:10, SPEED: a folded
request gets no whole-launch `session_grep`, which would mix the arms; a line its switch prints only at boot needs
`--at-boot`), and has no launch timeline (`until`, `seconds`, `snaps_at`); never with `session.at_boot`
(`ask --at-boot`) or gpud `--no-fold`. Kinds come from the request build's settings table (`dev_warm.apply_kinds`);
a build without one folds nothing. A folded switch the game refuses as not Live is put back at boot (`unfold`).
The request keeps `folded` ({name: value}), and its answer carries it.
"""

from __future__ import annotations

import json
from pathlib import Path

import dev_serve
import dev_warm

NOT_LIVE = ("not Live", "Restart", "Retranslate", "restart", "retranslate")


class Kinds:
    """Settings tables per build tree, read again when the table file changes."""

    def __init__(self, read=dev_warm.apply_kinds):
        self.read = read
        self.cache: dict[str, tuple] = {}

    def __call__(self, tree: Path) -> dict[str, str]:
        try:
            stamp = (tree / dev_warm.SETTINGS_TABLE).stat().st_mtime
        except OSError:
            stamp = None
        key = str(tree).lower()
        hit = self.cache.get(key)
        if hit is None or hit[0] != stamp:
            hit = (stamp, self.read(tree) or {})
            self.cache[key] = hit
        return hit[1]


def why_not(req: dict) -> str | None:
    """Why a session request keeps its restart set at boot, or None when it may be folded."""
    s = req.get("session") or {}
    if not s.get("restart"):
        return "no restart switches"
    if s.get("at_boot"):
        return "asked at boot"
    if s.get("clean_exit"):
        return "asks a clean exit"
    if s.get("until") or float(s.get("seconds") or 0) > 0 or s.get("snaps_at"):
        return "a launch timeline (until, seconds or snaps-at)"
    if not dev_serve.measures(req) and not dev_serve.snap_count(req) and not req.get("grep"):
        # A snap or --grep request is judged by its PNG or its own window's lines, which a Live switch set per request
        # gives the same; one with nothing of its own is judged by the whole launch's numbers.
        return "no numbers, PNG or --grep of its own (it is judged by the launch's)"
    if req.get("folded") is not None:
        return "folded already"
    return None


def fold(req: dict, kinds: dict[str, str], base_save: str = dev_serve.SERVE_SAVE, train: bool = True) -> dict | None:
    """The request with its Live restart switches moved to `set`, or None when nothing moves. With nothing left at
    boot, on train and the base save, it is a live request (no `session`; `folded_session` keeps the old one)."""
    if why_not(req) is not None:
        return None
    s = dict(req["session"])
    restart = dict(s.get("restart") or {})
    live = {k: v for k, v in restart.items() if kinds.get(k) == "Live" and k not in (req.get("unset") or [])}
    if not live:
        return None
    out = dict(req)
    out["set"] = {**live, **(req.get("set") or {})}
    out["folded"] = live
    s["restart"] = {k: v for k, v in restart.items() if k not in live}
    if not s["restart"] and train and (s.get("save") or base_save) == base_save:
        out.pop("session")
        out["folded_session"] = s
    else:
        out["session"] = s
    return out


def unfold(req: dict) -> dict:
    """A folded request as it was asked, kept at boot from now on (the game refused a folded switch)."""
    out = {k: v for k, v in req.items() if k not in ("folded", "folded_session", "session")}
    s = dict(req.get("session") or req.get("folded_session") or {})
    s["restart"] = {**(s.get("restart") or {}), **(req.get("folded") or {})}
    s["at_boot"] = True
    out["session"] = s
    out["set"] = {k: v for k, v in (req.get("set") or {}).items() if k not in (req.get("folded") or {})}
    return out


def refused_not_live(result: dict, req: dict) -> bool:
    """The game refused one of the request's folded switches as not Live."""
    names = set(req.get("folded") or {})
    return any(any(f"{n}=" in x or f"{n} " in x for n in names) and any(w in x for w in NOT_LIVE)
               for x in result.get("refused") or [])


def fold_queue(root: Path, tree_of, kinds: Kinds, seen: set, out=print) -> list[str]:
    """Folds every queued session request that can be (`fold`); the ids. `tree_of(req)` is the request's build tree
    and whether it is train. Only a folded request is written back; the ids looked at go in `seen`."""
    done = []
    for path in dev_serve.queued(root):
        if path.stem in seen:
            continue
        req = dev_serve.read_json(path)
        if req is None:
            continue
        seen.add(path.stem)
        if not req.get("session") or why_not(req) is not None:
            continue
        try:
            tree, is_train = tree_of(req)
        except ValueError:
            continue
        new = fold(req, kinds(tree), train=is_train)
        if new is None or not path.exists():
            continue
        dev_serve.write_whole(path, json.dumps(new, indent=1))
        done.append(req["id"])
        where = "the base session" if "session" not in new else "a launch keeping " + (
            ", ".join(f"{k}={v}" for k, v in new["session"]["restart"].items()) or "no switch at boot")
        out(f"DEV gpud: request {req['id']}: {', '.join(new['folded'])} Live, set per request; served in {where}")
    return done
