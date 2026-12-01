"""tools/dev_serve.py and `dev.py serve|ask`: one running game serves queued requests (teleport, Live switches,
steady wait, snap, measured window). The game never starts: the tests play its part through the log and the
request folder."""

import json
import os
import sys
import time
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_serve  # noqa: E402
from test_dev_early import PACING, window  # noqa: E402
from test_dev_train import load_dev  # noqa: E402

PACE = (
    "2026-11-29T13:00:00Z  INFO victory_gpu::pacing: frame pacing: {frames} frames in 5.0 s ({fps} fps), "
    "frame time p50 {p50} ms p95 60.0 ms p99 {p99} ms max {mx} ms, 0 over 50 ms, {over} over 100 ms, "
    "present interval sd 9.0 ms jitter 4.0 ms; 1500 draws/frame\n"
)


def pace(fps=30.0, p50=33.0, p99=50.0, mx=80.0, over=0):
    return PACE.format(frames=int(fps * 5), fps=fps, p50=p50, p99=p99, mx=mx, over=over)


class Game:
    """Plays the game's side: answers every .req in the inbox as victory-gpu `serve.rs` would."""

    def __init__(self, root, refuse=(), why="VICTORY_X is Restart, not Live"):
        self.inbox = root / "inbox"
        self.refuse = refuse
        self.why = why
        self.seen = []

    def answer(self):
        log = ""
        for req in sorted(self.inbox.glob("*.req")):
            seq = req.stem
            lines = [x for x in req.read_text(encoding="utf-8").splitlines() if x]
            self.seen.append(lines)
            out = []
            for x in lines:
                bad = any(x.startswith(r) for r in self.refuse)
                out.append(f"serve: request {seq} {x} " + (f"failed ({self.why})" if bad else "ok"))
            out.append(f"serve: request {seq} done")
            (self.inbox / f"{seq}.out").write_text("\n".join(out) + "\n", encoding="utf-8")
            req.unlink()
            log += "".join(f"2026-11-29T13:00:00Z  INFO victory_gpu::serve: {x}\n" for x in out)
        return log


def server(tmp_path, idle_s=300.0, ready=True):
    printed = []
    s = dev_serve.Server(tmp_path / "serve", idle_s, tmp_path / "snaps", {"log": "serve_1.log"}, out=printed.append)
    s.ready = ready
    s.early_s = 0.0
    s.place_check = False
    return s, printed


def png(path, letterbox=False, black=False):
    import numpy as np
    from PIL import Image

    a = np.full((540, 960, 3), 0 if black else 120, dtype=np.uint8)
    if letterbox:
        a[:30] = 0
        a[-30:] = 0
    path.parent.mkdir(parents=True, exist_ok=True)
    Image.fromarray(a).save(path)
    return path


def saved(path):
    return f"2026-11-29T13:00:00Z  INFO victory_gpu::snap: snap saved path={path} frame=900\n"


def ask(root, **kw):
    req = dev_serve.make_request("job1", kw.get("script"), kw.get("sets", {}), kw.get("steady", 0.0),
                                 kw.get("snap", False), kw.get("measure", 0.0), 600.0, settle=kw.get("settle"))
    dev_serve.queue_request(root, req)
    return req


def test_requests_that_ask_nothing_or_exit_or_bad_names_are_refused():
    with pytest.raises(dev_serve.AskError, match="asks nothing"):
        dev_serve.make_request("j", None, {}, 0, False, 0, 60)
    with pytest.raises(dev_serve.AskError, match="exit"):
        dev_serve.make_request("j", "teleport=1,2,3;exit@5", {}, 0, False, 0, 60)
    with pytest.raises(dev_serve.AskError, match="VICTORY_"):
        dev_serve.make_request("j", None, {"FOO": "1"}, 0, False, 0, 60)
    r = dev_serve.make_request("job/x", "teleport=1,2,3", {"VICTORY_A": "1"}, 10, True, 20, 60, now=0.0)
    assert r["id"] == "19700101T000000000-job_x" and r["set"] == {"VICTORY_A": "1"}


def test_a_request_is_served_phase_by_phase_and_its_switches_undone(tmp_path):
    s, printed = server(tmp_path)
    root = tmp_path / "serve"
    game = Game(root)
    assert s.feed("mapped at 0x0\n", 10.0) is None
    assert json.loads((root / "status.json").read_text())["state"] == "boot"
    req = ask(root, script="teleport=1,2,3", sets={"VICTORY_A": "1"}, steady=10, snap=True, measure=20)
    s.feed(window(), 30.0)
    assert s.world_at == 30.0 and s.job is not None and s.job.phase == "send"
    assert not (root / "queue" / f"{req['id']}.json").exists()
    log = game.answer()
    assert game.seen[0] == [f"mark request {req['id']} begin", "set VICTORY_A=1", "script teleport=1,2,3"]
    s.feed(log, 31.0)
    assert s.job.phase == "trainer"
    s.feed("2026-11-29T13:00:00Z  INFO victory_gpu::modmenu::script: trainer script: teleport=1,2,3 ok at_s=1 (landed)\n", 33.0)
    assert s.job.phase == "settle"
    s.feed(pace(over=6), 38.0)
    s.feed(pace(), 43.0)
    assert s.job.phase == "settle"
    s.feed(pace(), 48.0)
    assert s.job.phase == "snap"
    game.answer()
    assert game.seen[-1] == ["snap"]
    png = tmp_path / "snaps" / "snap-0050s-f900.png"
    png.parent.mkdir(parents=True)
    png.write_bytes(b"png")
    s.feed(f"2026-11-29T13:00:00Z  INFO victory_gpu::snap: snap saved path={png} frame=900\n", 50.0)
    assert s.job.phase == "measure"
    s.feed(pace(fps=99.0), 52.0)
    s.feed(pace(fps=30.0, p99=60.0) + pace(fps=20.0, over=2, mx=140.0), 60.0)
    assert s.job is not None
    s.feed("", 70.0)
    assert s.job is None
    result = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert result["ok"] and result["settled"] and result["settle"] == "steady" and result["trainer"][0].startswith("trainer script: teleport=1,2,3 ok")
    assert result["snaps"] == [str(root / "results" / req["id"] / png.name)]
    assert result["measure"] == {"windows": 2, "secs": 10.0, "frames": 250, "fps": 25.0, "p50_ms": 33.0,
                                 "p99_ms": 60.0, "p99_med_ms": 55.0, "max_ms": 140.0, "over100": 2, "draws": 1500}
    assert result["phases_s"] == {"send": 1.0, "trainer": 2.0, "settle": 15.0, "snap": 2.0, "measure": 20.0}
    assert result["launch_age_s"] >= 0, "how long the game had been in its world when the request began"
    assert game.answer() == "" or game.seen[-1] == ["set VICTORY_A="], "the switch goes back after the request"
    assert game.seen[-1] == ["set VICTORY_A="]
    assert any("request" in p and " ok in 40s" in p for p in printed), printed


def test_a_refused_switch_fails_the_request_and_the_next_one_is_served(tmp_path):
    s, _ = server(tmp_path)
    root = tmp_path / "serve"
    game = Game(root, refuse=("set VICTORY_X",))
    s.feed(window(), 30.0)
    first = ask(root, sets={"VICTORY_X": "1"}, measure=5)
    time.sleep(0.002)
    second = ask(root, script="state")
    s.feed("", 31.0)
    s.feed(game.answer(), 32.0)
    r = json.loads((root / "results" / f"{first['id']}.json").read_text())
    assert not r["ok"] and "not Live" in r["error"]
    s.feed("", 33.0)
    assert s.job.req["id"] == second["id"]


def test_a_fatal_line_fails_the_request_in_hand_and_ends_the_game(tmp_path):
    s, _ = server(tmp_path)
    root = tmp_path / "serve"
    s.feed(window(), 30.0)
    req = ask(root, measure=20)
    s.feed("", 31.0)
    assert s.feed("2026-11-29T13:00:00Z ERROR victory_gpu::host: device removed: hung (0x887A0006)\n", 32.0) is None
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert not r["ok"] and "died" in r["error"]
    assert s.feed("", 43.0) == "fatal"


def test_idle_ends_the_game_with_an_exit_request(tmp_path):
    s, printed = server(tmp_path, idle_s=20)
    root = tmp_path / "serve"
    s.feed(window(), 30.0)
    s.feed("", 45.0)
    assert not list((root / "inbox").glob("*.req"))
    assert s.feed("", 51.0) is None
    assert [p.read_text().strip() for p in (root / "inbox").glob("*.req")] == ["exit"]
    assert s.feed("", 70.0) is None
    assert s.feed("", 82.0) == "until"
    assert "idle 20 s" in printed[-1] or any("idle 20 s" in p for p in printed)


def test_ask_waits_for_its_answer_and_withdraws_when_no_server_lives(tmp_path):
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    req = ask(root, measure=5)
    said = []
    assert dev_serve.wait_result(root, req["id"], 60, out=said.append, sleep=lambda s: None) is None
    assert "no server alive" in said[-1] and not (root / "queue" / f"{req['id']}.json").exists()
    (root / "results" / "x.json").write_text('{"id": "x", "ok": true}', encoding="utf-8")
    assert dev_serve.wait_result(root, "x", 60, out=said.append)["ok"]


def test_dev_py_ask_needs_a_live_server_and_prints_the_answer(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev, "SERVE_DIR", tmp_path / "serve")
    assert dev.main(["ask", "--measure", "5"]) == 1
    assert "DEV ask FAIL reason=no_server" in capsys.readouterr().out
    assert dev.main(["ask", "--no-snap"]) == 1
    assert "asks nothing" in capsys.readouterr().out

    def fake_wait(root, rid, timeout_s, out=print):
        return {"id": rid, "ok": True, "waited_s": 3.0, "served_s": 25.0, "phases_s": {"settle": 10.0},
                "settle": "streaming", "settled": True, "measure": {"fps": 31.5, "p50_ms": 31.0, "windows": 3}, "snaps": ["a.png"]}

    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"pid": 1})
    monkeypatch.setattr(dev.dev_serve, "wait_result", fake_wait)
    assert dev.main(["ask", "--teleport", "1,2,3", "--set", "VICTORY_A=1", "--snap", "--measure", "20"]) == 0
    out = capsys.readouterr().out
    assert "DEV ask PASS" in out and "fps=31.5" in out and "settle_s=10" in out and "settle=streaming settled=yes" in out and "snaps=1" in out
    queued = json.loads(next((tmp_path / "serve" / "queue").glob("*.json")).read_text())
    assert queued["script"] == "teleport=1,2,3;time=12:00;freeze=1;heading=0", "an fps question: the scene pinned"
    assert queued["set"] == {"VICTORY_A": "1"}


def test_dev_py_serve_launches_with_the_serve_dir_and_relaunches_once_after_a_death(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev, "SERVE_DIR", tmp_path / "serve")
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    seen = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        seen.append(overrides)
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        if len(seen) == 1:
            ask(tmp_path / "serve", measure=5)
            return {"boot_s": 30.0, "died_why": "device_removed"}, 0, 0, 0
        return {"boot_s": 28.0}, 0, 0, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    assert dev.main(["serve", "--idle-s", "60"]) == 0
    out = capsys.readouterr().out
    assert len(seen) == 2 and "DEV serve PASS launches=2" in out
    assert seen[0]["VICTORY_SERVE_DIR"] == str(tmp_path / "serve" / "inbox")
    assert seen[0]["VICTORY_TRAINER_SCRIPT"] == dev_serve.BASE_SCRIPT


def test_pacing_constants_agree_with_dev_early():
    line = PACING.format(frames=150, fps=30.0, p50=33.0, over=1, draws=1500)
    assert dev_serve.PACING_FULL_RE.search(line).group(8) == "1"


def test_pictures_tell_a_cutscene_and_a_fade_from_free_roam(tmp_path):
    assert dev_serve.picture(png(tmp_path / "a.png", letterbox=True)) == "letterbox"
    assert dev_serve.picture(png(tmp_path / "b.png", black=True)) == "black"
    assert dev_serve.picture(png(tmp_path / "c.png")) == "clear"
    assert dev_serve.picture(tmp_path / "missing.png") is None
    assert dev_serve.teleports("time=12:00;teleport=1,2,3@5") and dev_serve.teleports("spot=last")
    assert not dev_serve.teleports("state@5") and not dev_serve.teleports(None)


def test_requests_wait_for_free_roam_after_the_world(tmp_path):
    s, printed = server(tmp_path, ready=False)
    root = tmp_path / "serve"
    game = Game(root)
    req = ask(root, script="teleport=1,2,3")
    s.feed(window(), 30.0)
    s.feed("", 31.5)
    assert not list((root / "inbox").glob("*.req")), "no check before world + ready_s"
    s.feed("", 32.0)
    game.answer()
    assert game.seen[-1] == ["snap"]
    s.feed(saved(png(tmp_path / "snaps" / "snap-1.png", letterbox=True)), 33.0)
    assert not s.ready and s.job is None and "letterbox picture at 33s" in printed[-1]
    assert json.loads((root / "status.json").read_text())["state"] == "settling"
    s.feed("", 35.5)
    assert not list((root / "inbox").glob("*.req")), "the next check READY_RETRY_S on"
    s.feed("", 36.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-2.png")), 37.0)
    assert s.ready and not s.cutscene and s.job.req["id"] == req["id"]
    assert [c["picture"] for c in s.ready_checks] == ["letterbox", "clear"]


def test_a_cutscene_that_never_ends_refuses_teleports_but_serves_the_rest(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_serve, "READY_WAIT_S", 20.0)
    s, printed = server(tmp_path, ready=False)
    root = tmp_path / "serve"
    game = Game(root)
    s.feed(window(), 30.0)
    s.feed("", 40.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-1.png", letterbox=True)), 51.0)
    assert s.ready and s.cutscene and "WARNING still letterbox" in printed[-1]
    tp = ask(root, script="teleport=1,2,3")
    s.feed("", 52.0)
    r = json.loads((root / "results" / f"{tp['id']}.json").read_text())
    assert not r["ok"] and "cutscene" in r["error"]


def test_a_letterboxed_snap_after_free_roam_is_only_noted_the_idle_camera_does_it(tmp_path):
    s, _ = server(tmp_path)
    root = tmp_path / "serve"
    game = Game(root)
    s.feed(window(), 30.0)
    req = ask(root, script="teleport=1,2,3", snap=True, measure=20, settle="none")
    s.feed("", 31.0)
    s.feed(game.answer(), 32.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: teleport=1,2,3 ok at_s=1 (landed)\n", 33.0)
    s.feed("", 34.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-9.png", letterbox=True)), 35.0)
    assert s.job.phase == "measure"
    s.feed("", 56.0)
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert r["ok"] and r["picture"] == "letterbox" and "idle camera" in r["notes"][-1]


def test_teleporting_runs_start_from_free_roam_unless_a_save_is_named(capsys):
    dev = load_dev()

    def run(save, script):
        import argparse
        args = argparse.Namespace(fast_boot=True, save=save, skip_intro=False)
        dev.apply_fast_boot(args, {"VICTORY_TRAINER_SCRIPT": script} if script else {})
        return args.save

    assert run(None, "teleport=1,2,3@5;state@10") == "house_spawn"
    assert "free roam" in capsys.readouterr().out
    assert run(None, "state@10") == "default_checkpoint"
    assert run(None, None) == "default_checkpoint"
    assert run("default_checkpoint", "spot=last") == "default_checkpoint"
    assert "WARNING" in capsys.readouterr().out
    assert dev.build_parser().parse_args(["serve"]).save == "house_spawn"
    assert dev.build_parser().parse_args(["serve", "--save", "x"]).save == "x"


def test_a_status_file_held_open_by_a_reader_does_not_stop_the_server(tmp_path, monkeypatch):
    s, _ = server(tmp_path)
    real = dev_serve.os.replace
    calls = []

    def busy(a, b):
        calls.append(b)
        if len(calls) < 3:
            raise PermissionError(5, "Access is denied")
        return real(a, b)

    monkeypatch.setattr(dev_serve.os, "replace", busy)
    monkeypatch.setattr(dev_serve.time, "sleep", lambda s: None)
    s.status("idle")
    assert len(calls) == 3 and json.loads((tmp_path / "serve" / "status.json").read_text())["state"] == "idle"
    monkeypatch.setattr(dev_serve.os, "replace", lambda a, b: (_ for _ in ()).throw(PermissionError(5, "denied")))
    s.status("idle")


def test_a_long_steady_wait_still_gives_the_snap_its_own_time(tmp_path):
    s, _ = server(tmp_path)
    root = tmp_path / "serve"
    game = Game(root)
    s.feed(window(), 30.0)
    req = ask(root, steady=10, snap=True)
    s.feed("", 31.0)
    s.feed(game.answer(), 32.0)
    s.feed(pace(over=9), 40.0)
    s.feed(pace(), 100.0)
    s.feed(pace(), 105.0)
    assert s.job.phase == "snap", "steady after 73 s; the snap is not timed out by it"
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-3.png")), 106.0)
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert r["ok"] and len(r["snaps"]) == 1 and r["picture"] == "clear"


def test_a_game_ended_by_the_servers_exit_request_did_not_die():
    dev = load_dev()
    text = "2026-11-29T16:06:00Z  INFO victory_gpu::serve: serve: request 9004 exit ok (ending the title)\n"
    assert dev.game_death(dev.RunEnd(False, 0, 300.0), text) is None


DS = "2026-11-29T13:00:00Z  INFO victory_hle::modules::dstorage: dstorage: last 5.0 s: 10 reads mb_per_s={mbs}\n"


def test_settle_defaults_follow_what_the_request_does():
    assert dev_serve.settle_mode("teleport=1,2,3", 0, None) == "streaming"
    assert dev_serve.settle_mode("spot=last", 0, None) == "streaming"
    assert dev_serve.settle_mode(None, 0, None) == "none", "measure-only: nothing to wait for"
    assert dev_serve.settle_mode("teleport=1,2,3", 10, None) == "steady"
    assert dev_serve.settle_mode(None, 0, "streaming") == "streaming"
    with pytest.raises(dev_serve.AskError, match="needs --steady"):
        dev_serve.settle_mode(None, 0, "steady")
    with pytest.raises(dev_serve.AskError, match="one of"):
        dev_serve.settle_mode(None, 0, "pacing")


def test_streaming_settles_once_reads_fall_off_for_two_windows():
    st = dev_serve.Streaming(100.0)
    for t, mbs in ((101, 81.4), (106, 23.9)):
        st.line(DS.format(mbs=mbs), float(t))
    assert st.done_at is None, "one quiet window is not enough"
    st.line(DS.format(mbs=20.2), 111.0)
    assert st.done_at == 111.0 and st.peak == 81.4
    st = dev_serve.Streaming(100.0)
    for t, mbs in ((101, 5.0), (102, 4.0)):
        st.line(DS.format(mbs=mbs), float(t))
    assert st.done_at is None, "at least STREAM_MIN_S after the steps"
    st.line(DS.format(mbs=3.0), 106.0)
    assert st.done_at == 106.0
    st = dev_serve.Streaming(0.0)
    for t, mbs in ((5, 63.0), (10, 43.8), (15, 26.4), (20, 40.0), (25, 26.9), (30, 27.0)):
        st.line(DS.format(mbs=mbs), float(t))
    assert st.done_at == 30.0, "a burst back over half the peak starts the count again"


def test_streaming_that_holds_level_after_its_peak_settles_without_the_whole_wait():
    # 2026-11-30 heappass 192209: 143 MB/s, then 72-104 for good; it waited the whole SETTLE_WAIT_S (45 s).
    st = dev_serve.Streaming(0.0)
    for t, mbs in ((5, 143.0), (10, 105.0), (15, 57.0), (20, 104.0), (25, 75.0)):
        st.line(DS.format(mbs=mbs), float(t))
    assert st.done_at is None, "104 then 75: still falling"
    st.line(DS.format(mbs=74.0), 30.0)
    assert st.done_at == 30.0 and st.how == "flat"
    st = dev_serve.Streaming(0.0)
    for t, mbs in ((5, 40.0), (10, 30.0), (15, 30.0)):
        st.line(DS.format(mbs=mbs), float(t))
    assert st.done_at is None, "level, but not before STREAM_FLAT_FROM_S"
    st = dev_serve.Streaming(0.0)
    for t, mbs in ((5, 500.0), (25, 400.0), (30, 400.0), (35, 390.0)):
        st.line(DS.format(mbs=mbs), float(t))
    assert st.done_at is None, "a heavy level (a drive) is not settled"
    st = dev_serve.Streaming(0.0)
    for t, mbs in ((5, 90.0), (10, 30.0), (15, 20.0)):
        st.line(DS.format(mbs=mbs), float(t))
    assert st.done_at == 15.0 and st.how == "quiet"

def test_a_line_a_second_is_judged_by_its_last_five_seconds():
    # VICTORY_DSTORAGE_LINE_S=1: the mean of the last 5 s against half the peak 5 s, three lines in a row.
    one = "2026-11-29T13:00:00Z  INFO victory_hle::modules::dstorage: dstorage: last 1.0 s requests=9 mb_per_s={mbs}\n"
    st = dev_serve.Streaming(0.0)
    for t, mbs in enumerate((600.0, 500.0, 120.0, 30.0, 12.0, 9.0, 14.0, 10.0), 1):
        st.line(one.format(mbs=mbs), float(t))
    assert st.peak == pytest.approx(252.4), "what the first full 5 s read, per second"
    assert st.done_at is None, "two quiet seconds (37 and 15 MB/s over the last 5 s) are not enough"
    st.line(one.format(mbs=11.0), 9.0)
    assert st.done_at == 9.0 and st.how == "quiet"
    # 2026-12-01 001045836-coord-p1: the steady 20-50 MB/s after the burst is quiet (r11's rule: flat at 27 s).
    st = dev_serve.Streaming(0.0)
    for t, mbs in enumerate((50, 66, 47, 451, 176, 45, 99, 42, 77, 64, 122, 62, 29, 42, 32), 1):
        st.line(one.format(mbs=float(mbs)), float(t))
    assert st.done_at == 12.0 and st.how == "quiet"
    st = dev_serve.Streaming(0.0)
    st.line(one.format(mbs=300.0), 1.0)
    assert st.peak == 60.0, "one early 1 s line is not a 5 s burst"


def test_a_teleport_settles_on_streaming_and_a_measure_only_request_does_not_wait(tmp_path):
    s, _ = server(tmp_path)
    root = tmp_path / "serve"
    game = Game(root)
    s.feed(window(), 30.0)
    tp = ask(root, script="teleport=1,2,3", measure=5)
    s.feed("", 31.0)
    s.feed(game.answer(), 32.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: teleport=1,2,3 ok at_s=1 (landed)\n", 33.0)
    assert s.job.phase == "settle"
    s.feed(DS.format(mbs=90.0) + pace(over=30), 38.0)
    s.feed(DS.format(mbs=30.0) + pace(over=30), 43.0)
    assert s.job.phase == "settle", "pacing never steadies here; streaming is what it waits for"
    s.feed(DS.format(mbs=12.0) + pace(over=30), 48.0)
    assert s.job.phase == "measure"
    s.feed("", 54.0)
    r = json.loads((root / "results" / f"{tp['id']}.json").read_text())
    assert r["settle"] == "streaming" and r["settled"] and r["phases_s"]["settle"] == 15.0
    assert r["settle_mbs"] == [90.0, 30.0, 12.0]
    m = ask(root, sets={"VICTORY_A": "1"}, measure=5)
    s.feed("", 55.0)
    s.feed(game.answer(), 56.0)
    assert s.job.phase == "measure" and s.job.result["phases_s"]["settle"] == 0.0
    assert m["settle"] == "none"


def test_a_snap_soon_after_a_teleport_is_noted_as_still_adapting(tmp_path):
    s, _ = server(tmp_path)
    root = tmp_path / "serve"
    game = Game(root)
    s.feed(window(), 30.0)
    early = ask(root, script="teleport=1,2,3", snap=True, settle="none")
    s.feed("", 31.0)
    s.feed(game.answer(), 32.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: teleport=1,2,3 ok at_s=1 (landed)\n", 33.0)
    s.feed("", 34.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-9.png")), 35.0)
    r = json.loads((root / "results" / f"{early['id']}.json").read_text())
    assert r["ok"] and r["snap_after_steps_s"] == 0.0 and "still adapting" in r["notes"][0]
    assert "snap_after_steps_s=0.0" in dev_serve.result_fields(r)
    late = ask(root, script="teleport=1,2,4", snap=True)
    s.feed("", 36.0)
    s.feed(game.answer(), 37.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: teleport=1,2,4 ok at_s=6 (landed)\n", 38.0)
    s.feed(DS.format(mbs=10.0), 43.0)
    s.feed(DS.format(mbs=10.0), 46.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-10.png")), 47.0)
    r = json.loads((root / "results" / f"{late['id']}.json").read_text())
    assert r["ok"] and r["snap_after_steps_s"] >= dev_serve.ADAPT_S and not r.get("notes")
    still = ask(root, sets={"VICTORY_A": "1"}, snap=True)
    s.feed("", 48.0)
    s.feed(game.answer(), 49.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-11.png")), 50.0)
    r = json.loads((root / "results" / f"{still['id']}.json").read_text())
    assert r["ok"] and "snap_after_steps_s" not in r, "no teleport: nothing to adapt to"


def test_with_the_nudge_a_letterboxed_teleport_snap_is_a_cutscene(tmp_path):
    printed = []
    s = dev_serve.Server(tmp_path / "serve", 300, tmp_path / "snaps", {"log": "x", "nudge": True}, out=printed.append)
    s.ready = True
    s.early_s = 0.0
    s.place_check = False
    root = tmp_path / "serve"
    game = Game(root)
    s.feed(window(), 30.0)
    req = ask(root, script="teleport=1,2,3", snap=True, settle="none")
    s.feed("", 31.0)
    s.feed(game.answer(), 32.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: teleport=1,2,3 ok at_s=1 (landed)\n", 33.0)
    s.feed("", 34.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-9.png", letterbox=True)), 35.0)
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert not r["ok"] and "cutscene" in r["error"]


def test_the_nudge_turns_the_camera_a_little_and_back_every_ten_seconds():
    spans = dev_serve.nudge_script(45).split(";")
    assert spans == ["RX+@20+0.05", "RX-@20.05+0.05", "RX+@30+0.05", "RX-@30.05+0.05",
                     "RX+@40+0.05", "RX-@40.05+0.05"]
    assert len(dev_serve.nudge_script(1800 + 120)) < 16000, "fits the launcher's command line"


def test_dev_py_serve_nudges_unless_told_not_to(tmp_path, monkeypatch):
    dev = load_dev()
    monkeypatch.setattr(dev, "SERVE_DIR", tmp_path / "serve")
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    seen = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        seen.append(overrides)
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        return {"boot_s": 28.0}, 0, 0, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    assert dev.main(["serve", "--override", "VICTORY_PAD_SCRIPT=LT@5+1"]) == 0
    assert seen[-1]["VICTORY_PAD_SCRIPT"].startswith("LT@5+1;RX+@20+0.05;")
    assert dev.main(["serve", "--no-nudge"]) == 0
    assert "VICTORY_PAD_SCRIPT" not in seen[-1]


@pytest.mark.parametrize("field", ["value", "name", "script", "unset", "cr", "nul", "u2028"])
def test_a_line_break_in_any_value_is_refused_before_it_reaches_the_game(tmp_path, field):
    sets, script, unset = {"VICTORY_A": "1"}, "teleport=1,2,3", []
    if field == "value":
        sets = {"VICTORY_A": "1\nexit"}
    elif field == "name":
        sets = {"VICTORY_A\nexit\nset VICTORY_B": "1"}
    elif field == "script":
        script = "teleport=1,2,3\nexit"
    elif field == "unset":
        unset = ["VICTORY_A\nexit"]
    elif field == "cr":
        sets = {"VICTORY_A": "1\rexit"}
    elif field == "nul":
        sets = {"VICTORY_A": "1\x00"}
    else:
        script = "teleport=1,2,3\u2028exit"
    root = tmp_path / "serve"
    req = {"id": "20261130T000000000-j", "job": "j", "script": script, "set": sets, "unset": unset,
           "settle": "none", "snaps": 0, "measure_s": 0, "queued_at": 0.0}
    with pytest.raises(dev_serve.AskError, match="line break or control character"):
        dev_serve.queue_request(root, req)
    assert not root.exists() or not list((root / "queue").glob("*"))
    dev_serve.dirs(root)
    # Written by hand (or an older ask) straight into the queue: the server fails it and sends the game nothing.
    dev_serve.write_whole(root / "queue" / f"{req['id']}.json", json.dumps(req))
    s, printed = server(tmp_path)
    game = Game(root)
    s.feed(window(), 30.0)
    game.answer()
    assert game.seen == [], "no .req went to the game"
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert not r["ok"] and "line break or control character" in r["error"]


def test_send_drops_a_line_with_a_control_character(tmp_path):
    s, printed = server(tmp_path)
    s._send(["mark request x begin", "set VICTORY_A=1\nexit"])
    seen = Game(tmp_path / "serve")
    seen.answer()
    assert seen.seen == [["mark request x begin"]] and "not sent" in printed[-1]


def test_two_asks_in_the_same_millisecond_get_their_own_ids_and_answers(tmp_path):
    root = tmp_path / "serve"
    off = dev_serve.make_request("job", None, {"VICTORY_A": "0"}, 0, False, 0, 60, now=1000.0)
    on = dev_serve.make_request("job", None, {"VICTORY_A": "1"}, 0, False, 0, 60, now=1000.0)
    third = dev_serve.make_request("job", None, {"VICTORY_A": "2"}, 0, False, 0, 60, now=1000.0)
    assert off["id"] == on["id"], "same millisecond, same job: the same stamp"
    paths = [dev_serve.queue_request(root, r) for r in (off, on, third)]
    assert [r["id"] for r in (off, on, third)] == [off["id"], off["id"] + "-2", off["id"] + "-3"]
    assert [json.loads(p.read_text())["set"]["VICTORY_A"] for p in paths] == ["0", "1", "2"]
    assert not list((root / "queue").glob("*.claim")), "claims go once written"
    # An id already answered, or one another process holds a claim on, is not reused either.
    os.replace(paths[0], paths[0].with_suffix(".taken"))
    dev_serve.write_result(root, {"id": off["id"], "ok": True})
    paths[0].with_suffix(".taken").unlink()
    (root / "queue" / f"{off['id']}-4.claim").write_text("")
    again = dev_serve.make_request("job", None, {"VICTORY_A": "3"}, 0, False, 0, 60, now=1000.0)
    dev_serve.queue_request(root, again)
    assert again["id"] == off["id"] + "-5"


def test_a_second_abab_value_with_a_line_break_is_refused_up_front(tmp_path):
    abab = {"name": "VICTORY_A", "values": ["0", "1\nexit"], "segments": 4, "segment_s": 10.0}
    req = dev_serve.make_request("j", "teleport=1,2,3", {}, 0, False, 0, 60, abab=abab)
    assert dev_serve.unsafe_values(req) == ["abab VICTORY_A=1\nexit"]
    with pytest.raises(dev_serve.UnsafeRequest, match="abab VICTORY_A"):
        dev_serve.queue_request(tmp_path / "serve", req)


def test_queue_full_caps_per_job_and_total(tmp_path, monkeypatch):
    root = tmp_path / "serve"
    (root / "queue").mkdir(parents=True)
    for rid in ("20261130T100000000-cpuhot", "20261130T100000001-cpuhot-2"):
        (root / "queue" / f"{rid}.json").write_text("{}")
    assert "cpuhot already has 2 queued" in dev_serve.queue_full(root, "cpuhot")
    assert dev_serve.queue_full(root, "lowmem") is None
    monkeypatch.setattr(dev_serve, "QUEUE_TOTAL", 3)
    (root / "queue" / "20261130T100000002-heapcap.json").write_text("{}")
    assert "the queue holds 3 requests" in dev_serve.queue_full(root, "lowmem")
    assert dev_serve.queue_full(root, "coord") is None





def step_line(text):
    return f"2026-11-29T13:00:00Z  INFO victory_gpu::modmenu::script: trainer script: {text} at_s=1 (x)\n"


def stuck_request(tmp_path, script):
    s, printed = server(tmp_path)
    root = tmp_path / "serve"
    game = Game(root)
    req = ask(root, script=script, settle="none")
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    assert s.job.phase == "trainer" and s.job.trainer.pushed == 31.0
    return s, root, req


def test_a_stuck_trainer_step_fails_the_request_a_minute_after_its_time_not_at_the_whole_scripts_cap(tmp_path):
    """2026-11-30: 8 requests waited TRAINER_WAIT_S + their last @N (158-290 s) for steps the game never reported.
    The same script: before, it failed at 31 + 120 + 40 = 191 s; now 60 s after the stuck step's time (@20)."""
    script = "teleport=1,2,3;vehicle=x@20;state@40"
    s, root, req = stuck_request(tmp_path, script)
    assert s.job.trainer.wait_s == 160.0, "the old cap: 120 + the last @N"
    s.feed(step_line("teleport=1,2,3 ok"), 33.0)
    s.feed("", 110.0)
    assert s.job is not None, "under STEP_STALL_S past @20"
    s.feed("", 112.0)
    assert s.job is None
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert not r["ok"] and "'vehicle=x' not reported 61 s after its time (@20)" in r["error"]
    assert r["phases_s"]["trainer"] == 81.0, "was 160 s"


def test_any_step_line_or_a_running_finder_keeps_a_slow_runner_alive(tmp_path):
    s, root, req = stuck_request(tmp_path, "vehicle=x@5;state@400")
    # Steps left over from an earlier request run first: each line shows the runner moving.
    for t in (60.0, 110.0, 160.0):
        s.feed(step_line("teleport=9,9,9 ok"), t)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer state: at_s=9 pos=1,2,3\n", 200.0)
    assert s.job.trainer.moved == 160.0, "an every-state line is not a step of this runner moving"
    assert s.job is not None and s.job.trainer.steps == ["vehicle=x", "state"]
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: finder heading started at_s=170.0 (for vehicle=x)\n", 215.0)
    s.feed("", 500.0)
    assert s.job is not None, "a finder may take FINDER_STALL_S"
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: finder heading done at_s=470.0 in 300.0 s (ok)\n", 520.0)
    s.feed(step_line("vehicle=x ok"), 521.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer state: at_s=480 pos=1,2,3\n", 522.0)
    s.feed("", 523.0)
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert r["ok"], r


def test_a_launch_timed_step_has_no_stall_check():
    t = dev_serve.Trainer.of("state@launch+90")
    t.pushed = 10.0
    assert t.at_s == [None] and t.stalled(10_000.0) is None
    t = dev_serve.Trainer.of("state@3")
    t.pushed = 10.0
    assert t.stalled(72.9) is None and "not reported" in t.stalled(73.1)


TP_OK = "2026-11-29T13:00:00Z  INFO x: trainer script: teleport=-2381.6,-5517.2,2.4 ok at_s=6 (landed -2381.60,-5517.20,2.40, 0.00 m off)\n"
HOUSE = "2026-11-29T13:00:00Z  INFO x: trainer where: at_s=30.0 pos=-2350.13,-5529.22,7.00\n"
DOCK = "2026-11-29T13:00:00Z  INFO x: trainer where: at_s=60.0 pos=-2381.60,-5517.20,2.40\n"


def teleport_and_settle(s, game, t):
    """The request's teleport lands (as the game reports it) and streaming settles; returns the time after."""
    s.feed(TP_OK, t)
    s.feed(DS.format(mbs=90.0), t + 5.0)
    s.feed(DS.format(mbs=10.0), t + 10.0)
    s.feed(DS.format(mbs=9.0), t + 15.0)
    return t + 15.0


def test_teleport_target_is_the_last_teleport_of_a_placing_script():
    assert dev_serve.teleport_target("teleport=-2381.6,-5517.2,2.4") == (-2381.6, -5517.2, 2.4)
    assert dev_serve.teleport_target("time=12:00@0;teleport=1,2,3@1") == (1.0, 2.0, 3.0)
    assert dev_serve.teleport_target("teleport=1,2,3;spot=2") is None
    assert dev_serve.teleport_target("teleport=1,2,3;vehicle=x") is None, "not a placing script"
    assert dev_serve.teleport_target("spot=1") is None and dev_serve.teleport_target(None) is None


def test_a_teleport_the_game_undid_is_sent_again_before_the_snap(tmp_path):
    # 2026-11-30 (cpuhot 184709444): teleport sent 5.5 s after the world, reported landed 0.00 m off, every PNG
    # showed the house the save starts in.
    s, printed = server(tmp_path)
    s.place_check = True
    root = tmp_path / "serve"
    game = Game(root)
    req = ask(root, script="teleport=-2381.6,-5517.2,2.4", snap=True)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    t = teleport_and_settle(s, game, 32.0)
    assert s.job.phase == "place", "after the settle the position is read, not snapped yet"
    game.answer()
    assert game.seen[-1] == ["script where"]
    s.feed(HOUSE, t + 1.0)
    assert s.job.phase == "trainer" and s.job.result["teleport_undone"][0]["off_m"] == 33.7
    game.answer()
    assert game.seen[-1] == ["script teleport=-2381.6,-5517.2,2.4"]
    assert any("teleport undone" in p and "sending it again" in p for p in printed), printed
    t = teleport_and_settle(s, game, t + 2.0)
    assert s.job.phase == "place"
    game.answer()
    s.feed(DOCK, t + 1.0)
    assert s.job.phase == "snap"
    game.answer()
    assert game.seen[-1] == ["snap"]
    s.feed(saved(png(tmp_path / "snaps" / "snap-1.png")), t + 2.0)
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert r["ok"] and r["where_after_settle"] == [-2381.6, -5517.2, 2.4] and len(r["teleport_undone"]) == 1
    assert r["teleport_undone"][0]["pos"] == [-2350.13, -5529.22, 7.0]
    assert r["phases_s"]["settle"] == 30.0, "both settles counted"


def test_a_teleport_undone_every_time_fails_the_request(tmp_path):
    s, _ = server(tmp_path)
    s.place_check = True
    root = tmp_path / "serve"
    game = Game(root)
    req = ask(root, script="teleport=-2381.6,-5517.2,2.4", snap=True)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    t = 32.0
    for _ in range(dev_serve.PLACE_RETRIES + 1):
        t = teleport_and_settle(s, game, t)
        game.answer()
        s.feed(HOUSE, t + 1.0)
        game.answer()
        t += 2.0
    assert s.job is None
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert not r["ok"] and "teleport undone 3 times" in r["error"] and not r.get("snaps")


def test_a_position_never_reported_is_noted_and_the_request_goes_on(tmp_path):
    s, _ = server(tmp_path)
    s.place_check = True
    root = tmp_path / "serve"
    game = Game(root)
    ask(root, script="teleport=1,2,3", snap=True)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: teleport=1,2,3 ok at_s=1 (landed)\n", 32.0)
    s.feed(DS.format(mbs=9.0) + DS.format(mbs=9.0), 40.0)
    assert s.job.phase == "place"
    s.feed("", 40.0 + dev_serve.WHERE_WAIT_S + 0.5)
    assert s.job.phase == "snap" and "not checked" in s.job.result["notes"][0]


def test_a_request_without_a_known_spot_is_not_checked(tmp_path):
    s, _ = server(tmp_path)
    s.place_check = True
    root = tmp_path / "serve"
    game = Game(root)
    ask(root, script="spot=1", snap=True)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: spot=1 ok at_s=1 (landed)\n", 32.0)
    s.feed(DS.format(mbs=9.0) + DS.format(mbs=9.0), 40.0)
    assert s.job.phase == "snap"


def test_a_request_stopped_at_its_refusal_is_answered_refused_and_only_its_applied_sets_go_back(tmp_path):
    """VICTORY_SERVE_STOP_ON_REFUSAL=1 (serve.rs): the game answers the lines after a failed one `skipped`; the
    request fails as refused, lists them, and puts back only the sets the game answered ok."""
    s, printed = server(tmp_path)
    root = tmp_path / "serve"
    req = ask(root, script="teleport=1,2,3", sets={"VICTORY_A": "1", "VICTORY_B": "1", "VICTORY_C": "1"})
    s.feed(window(), 30.0)
    inbox = root / "inbox"
    first = sorted(inbox.glob("*.req"))[0]
    seq = first.stem
    lines = [f"serve: request {seq} mark request {req['id']} begin ok",
             f"serve: request {seq} set VICTORY_A=1 ok (Live)",
             f"serve: request {seq} set VICTORY_B=1 failed (VICTORY_B is Restart, not Live)",
             f"serve: request {seq} set VICTORY_C=1 skipped (after set VICTORY_B=1 failed)",
             f"serve: request {seq} script teleport=1,2,3 skipped (after set VICTORY_B=1 failed)",
             f"serve: request {seq} done"]
    (inbox / f"{seq}.out").write_text("\n".join(lines) + "\n", encoding="utf-8")
    first.unlink()
    s.feed("", 31.0)
    assert s.job is None
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert not r["ok"] and r["error"].startswith("refused: set VICTORY_B=1: VICTORY_B is Restart")
    assert r["skipped"] == ["set VICTORY_C=1", "script teleport=1,2,3"]
    undo = [p.read_text(encoding="utf-8").split() for p in inbox.glob("*.req")]
    assert undo == [["set", "VICTORY_A="]], "B was refused and C skipped: neither changed"


def test_a_teleport_put_back_during_its_settle_is_sent_again_at_once(tmp_path):
    # 2026-11-30: 13 put-back teleports were found only after a whole settle (13-15 s) and settled again.
    s, printed = server(tmp_path)
    s.place_check = True
    root = tmp_path / "serve"
    game = Game(root)
    req = ask(root, script="teleport=-2381.6,-5517.2,2.4", snap=True)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    s.feed(TP_OK, 32.0)
    assert s.job.phase == "settle"
    game.answer()
    assert game.seen[-1] == ["script where"], "the position is read during the settle"
    s.feed(DOCK, 33.0)
    s.feed(DS.format(mbs=90.0), 35.0)
    game.answer()
    assert game.seen[-1] == ["script where"] and s.job.phase == "settle", "every WHERE_POLL_S"
    s.feed(HOUSE, 36.0)
    assert s.job.phase == "trainer"
    game.answer()
    assert game.seen[-1] == ["script teleport=-2381.6,-5517.2,2.4"]
    assert any("teleport undone" in p and "during the settle" in p for p in printed), printed
    s.feed(TP_OK, 37.0)
    assert s.job.phase == "settle" and s.job.where is None, "the put-back position is not read again"
    s.feed(DS.format(mbs=90.0), 42.0)
    s.feed(DS.format(mbs=10.0), 47.0)
    s.feed(DS.format(mbs=9.0), 52.0)
    assert s.job.phase == "place"
    game.answer()
    s.feed(DOCK, 53.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "snap-1.png")), 54.0)
    r = json.loads((root / "results" / f"{req['id']}.json").read_text())
    assert r["ok"] and len(r["teleport_undone"]) == 1 and r["teleport_undone"][0]["when"] == "during the settle"
    assert r["phases_s"]["settle"] == 19.0, "4 s of the first settle, not a whole one, plus the second"


def test_an_old_launch_reads_the_position_only_after_the_settle(tmp_path):
    s, _ = server(tmp_path)
    s.place_check = True
    root = tmp_path / "serve"
    game = Game(root)
    ask(root, script="teleport=-2381.6,-5517.2,2.4", snap=True)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0 + dev_serve.WHERE_POLL_UNTIL_S)
    s.feed(TP_OK, 32.0 + dev_serve.WHERE_POLL_UNTIL_S)
    game.answer()
    assert s.job.phase == "settle" and game.seen[-1] != ["script where"]
