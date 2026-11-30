"""tools/dev_hold.py: never wanted held between requests in every gpud launch (no wanted HUD or police in the
PNGs and numbers), on the server's side, with the game played by test_dev_serve's fake."""

import json
import sys
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_gpud  # noqa: E402
import dev_hold  # noqa: E402
from test_dev_early import window  # noqa: E402
from test_dev_serve import Game, ask, server  # noqa: E402

DONE_ON = "2026-11-30T15:00:00Z  INFO victory_gpu::modmenu::cheat: mod menu: direct never wanted true: Ok(())\n"
DONE_OFF = "2026-11-30T15:00:00Z  INFO victory_gpu::modmenu::cheat: mod menu: direct never wanted false: Ok(())\n"


def held_server(tmp_path):
    s, printed = server(tmp_path)
    s.hold = dev_hold.Hold(printed.append)
    return s, printed, Game(tmp_path / "serve")


def test_own_wanted_scripts_are_recognised():
    for script in ("direct=wanted:3", "teleport=1,2,3;wanted=2", "direct=never:off", "extra=never wanted off",
                   "teleport=1,2,3; direct = wanted:0"):
        assert dev_hold.own_wanted({"script": script}), script
    for script in ("teleport=-2755.4,-2914.8,12.3", "", "time=12:00@0", "spot=prison"):
        assert not dev_hold.own_wanted({"script": script}), script


def test_the_hold_goes_on_before_the_first_request_and_stays_out_of_it(tmp_path):
    s, printed, game = held_server(tmp_path)
    req = ask(tmp_path / "serve", script="teleport=-2755.4,-2914.8,12.3", snap=True)
    s.feed(window(), 30.0)
    assert s.job is None, "no request is taken before the hold is confirmed"
    game.answer()
    assert game.seen == [["script direct=never:on"]]
    s.feed("", 33.0)
    game.answer()
    assert len(game.seen) == 1, "not sent again within RESEND_S"
    s.feed(DONE_ON, 34.0)
    assert s.job is not None and s.job.req["id"] == req["id"]
    game.answer()
    assert game.seen[1][0] == f"mark request {req['id']} begin" and "script direct=never:on" not in game.seen[1]
    assert s.facts["never_wanted"] is True
    # A teleport does not lift it: the next request is taken at once, nothing sent first.
    s.hold.served(s.job.req)
    assert s.hold.ready({"script": "teleport=1,2,3"}, 40.0, lambda lines: game.seen.append(lines))
    assert len(game.seen) == 2


def test_a_request_that_sets_its_own_wanted_level_gets_the_hold_off_then_it_comes_back(tmp_path):
    hold = dev_hold.Hold(lambda _l: None)
    sent = []
    hold.line(DONE_ON)
    assert hold.state is True
    own = {"script": "teleport=1,2,3;direct=wanted:4"}
    assert not hold.ready(own, 10.0, sent.append) and sent == [["script direct=never:off"]]
    hold.line(DONE_OFF)
    assert hold.ready(own, 11.0, sent.append)
    hold.served(own)
    assert hold.state is None
    assert not hold.ready({"script": "teleport=1,2,3"}, 50.0, sent.append)
    assert sent[-1] == ["script direct=never:on"]


def test_a_hold_that_cannot_be_confirmed_is_given_up_for_the_launch_not_per_request(tmp_path):
    hold = dev_hold.Hold(lambda _l: None)
    sent = []
    req = {"script": "teleport=1,2,3"}
    t = 0.0
    while not hold.ready(req, t, sent.append):
        t += 1.0
    assert t == dev_hold.WAIT_S and len(sent) == int(dev_hold.WAIT_S / dev_hold.RESEND_S)
    assert "not confirmed in 30 s" in hold.off and hold.facts()["never_wanted"] is None
    assert hold.ready(req, t + 1, sent.append) and len(sent) == int(dev_hold.WAIT_S / dev_hold.RESEND_S)
    # A build without the row: given up at the first failure.
    other = dev_hold.Hold(lambda _l: None)
    assert not other.ready(req, 0.0, sent.append)
    other.line("trainer script: direct=never:on failed at_s=1 (MOD_DIRECT_NEVER: not in this build)")
    assert other.off and other.ready(req, 1.0, sent.append)
    # The serve channel's own answer when the trainer has no such row (train build, 2026-11-30 17:14).
    third = dev_hold.Hold(lambda _l: None)
    assert not third.ready(req, 0.0, sent.append)
    third.line("serve: request 9001 script direct=never:on failed (direct=never:on: direct: no such action)")
    assert third.off and third.ready(req, 1.0, sent.append)


def test_the_result_says_whether_the_hold_was_on(tmp_path):
    s, printed, game = held_server(tmp_path)
    req = ask(tmp_path / "serve", sets={"VICTORY_A": "1"}, settle="none")
    s.feed(window(), 30.0)
    s.feed(DONE_ON, 31.0)
    for t in range(32, 40):
        s.feed(game.answer(), float(t))
    r = json.loads((tmp_path / "serve" / "results" / f"{req['id']}.json").read_text())
    assert r["ok"] and r["never_wanted"] is True


def test_gpud_holds_never_wanted_only_where_the_direct_rows_are_on():
    assert dev_gpud.never_wanted_hold({"VICTORY_TRAINER_DIRECT": "1"}, print) is not None
    assert dev_gpud.never_wanted_hold({}, print) is None
    assert dev_gpud.never_wanted_hold({"VICTORY_TRAINER_DIRECT": "0"}, print) is None
