"""Never wanted, held through every gpud launch (Kyle, 2026-11-30: a teleport into the prison gives 4 stars, and the
wanted HUD, the red minimap and the cop markers at the screen edges pollute the PNGs and the frame numbers).

The game side is the trainer's direct row (`modmenu/direct.rs`, `VICTORY_TRAINER_DIRECT=1`): the script step
`direct=never:on` sets the max wanted level to 0, clears it, and the cheat tick clears it again every 15 ticks, so it
lasts through teleports for the rest of the process. The server (`dev_serve.Server.hold`) sends that step between
requests, never inside one: before it takes its first request of a launch (each launch is a new process), and again
after a request that set its own wanted level. A request whose script sets the wanted level itself (`direct=wanted:`,
`wanted=`, `direct=never:`, `extra=never wanted ...`) is served with the hold off (`direct=never:off` first), so its
stars stay. The step is confirmed by the cheat's own log line (`mod menu: direct never wanted true: Ok(())`); a hold
that cannot be confirmed in WAIT_S is given up for the rest of the launch (said in the status and each result) rather
than delaying every request."""

from __future__ import annotations

import re

ON, OFF = "direct=never:on", "direct=never:off"
# The cheat's answer to a never wanted change (`cheat.rs`, the tick after the row was set).
DONE_RE = re.compile(r"mod menu: direct never wanted (true|false): (Ok|Err)\b(.*)")
# A script step that sets the wanted level, or never wanted, itself.
OWN_WANTED_RE = re.compile(r"(?:^|;)\s*(?:direct\s*=\s*(?:wanted|never)\s*:|wanted\s*=|extra\s*=\s*never[ _-]*wanted)",
                           re.I)
# How long one change may take to be confirmed, and how often its step is sent again meanwhile (the trainer's image
# check may not have run yet at free roam: the step then fails and is sent again).
WAIT_S = 30.0
RESEND_S = 5.0
# A failed step that sending again will not fix (the build lacks the row, or the switch is off): give up at once.
HOPELESS = ("not in this build", " is off", "no such action", "want god:on|off")


def _step_re(step: str) -> re.Pattern:
    """The step's answer as the trainer logs it (`trainer script: <step>`) or as the serve channel does
    (`serve: request N script <step> failed (...)`)."""
    return re.compile(r"script:? " + re.escape(step))


def own_wanted(req: dict) -> bool:
    """Whether a request's script sets the wanted level (or never wanted) itself."""
    return bool(OWN_WANTED_RE.search(req.get("script") or ""))


class Hold:
    """The never wanted hold of one launch: `ready(req, elapsed, send)` before each take."""

    def __init__(self, out=print) -> None:
        self.out = out
        self.state: bool | None = None  # confirmed on / off; None: not known (a new process, or after own wanted)
        self.want: bool | None = None
        self.began: float | None = None
        self.sent_at: float | None = None
        self.off: str | None = None  # why the hold was given up for this launch
        self.last: str = ""

    def facts(self) -> dict:
        return {"never_wanted": self.state, **({"never_wanted_off": self.off} if self.off else {})}

    def line(self, line: str) -> None:
        m = DONE_RE.search(line)
        if m:
            on, ok = m.group(1) == "true", m.group(2) == "Ok"
            self.last = line[m.start():][:200]
            if ok:
                self.state = on
        elif self.want is not None and " failed" in line and (m := _step_re(ON if self.want else OFF).search(line)):
            self.last = line[m.start():][:200]
            if self.off is None and any(h in line for h in HOPELESS):
                self.off = f"never wanted cannot be set in this launch ({self.last}): given up"
                self.out(f"DEV serve: {self.off}")

    def ready(self, req: dict, elapsed: float, send) -> bool:
        """True when `req` may be taken now; else the hold's change is under way (`send` got its step)."""
        if self.off is not None:
            return True
        want = not own_wanted(req)
        if self.state == want:
            self.began = None
            return True
        if self.want != want or self.began is None:
            self.want, self.began, self.sent_at = want, elapsed, None
        if elapsed - self.began >= WAIT_S:
            self.off = (f"never wanted {'on' if want else 'off'} not confirmed in {WAIT_S:.0f} s"
                        + (f" (last: {self.last})" if self.last else "") + ": given up for this launch")
            self.out(f"DEV serve: {self.off}")
            return True
        if self.sent_at is None or elapsed - self.sent_at >= RESEND_S:
            self.sent_at = elapsed
            send(["script " + (ON if want else OFF)])
            if self.began == elapsed:
                self.out(f"DEV serve: never wanted {'on' if want else 'off'} before the next request")
        return False

    def served(self, req: dict) -> None:
        """After a request: one that set its own wanted level leaves the hold unknown (to be set again)."""
        if own_wanted(req):
            self.state = None
