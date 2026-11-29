"""tools/dev_gpud.py and `dev.py gpud|ask --submit/--wait/--result`: the one GPU owner. The game never starts:
the tests play its side through the log text and the request folder, as test_dev_serve does."""

import json
import os
import sys
import time
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_gpud  # noqa: E402
import dev_serve  # noqa: E402
from test_dev_early import window  # noqa: E402
from test_dev_serve import Game, png, saved  # noqa: E402
from test_dev_train import load_dev  # noqa: E402


def worktree(path: Path, exe: bytes = b"exe1", launcher: bytes = b"ps1", age_s: float = 3600) -> Path:
    exe_path = dev_gpud.exe_of(path)
    exe_path.parent.mkdir(parents=True, exist_ok=True)
    exe_path.write_bytes(exe)
    exe_path.with_suffix(".pdb").write_bytes(b"pdb")
    (path / "tools").mkdir(parents=True, exist_ok=True)
    (path / "tools" / "lancer_victory.ps1").write_bytes(launcher)
    old = time.time() - age_s
    os.utime(exe_path, (old, old))
    return path


def submit(root, n=[0], **kw):
    n[0] += 1
    req = dev_serve.make_request(kw.pop("job", "j"), kw.pop("script", None), kw.pop("sets", {}), kw.pop("steady", 0.0),
                                 kw.pop("snap", False), kw.pop("measure", 0.0), 600.0, now=1000.0 + n[0], **kw)
    dev_serve.queue_request(root, req)
    return req


def ids(root, paths):
    return [json.loads(p.read_text())["id"] for p in paths]


def test_base_env_is_read_and_merged_under_the_cli_and_restart_switches(tmp_path):
    env = tmp_path / "base.env"
    assert dev_gpud.read_base_env(env) == {}
    env.write_text("# keeps\nVICTORY_A=1\n\nVICTORY_B = 'x y'\n", encoding="utf-8")
    base = dev_gpud.read_base_env(env)
    assert base == {"VICTORY_A": "1", "VICTORY_B": "x y"}
    assert dev_gpud.launch_overrides(base, {"VICTORY_B": "2"}, {"VICTORY_A": "0", "VICTORY_C": "1"}) == {
        "VICTORY_A": "0", "VICTORY_B": "2", "VICTORY_C": "1"}
    for bad in ("FOO=1", "VICTORY_A", "victory_a=1"):
        env.write_text(bad + "\n", encoding="utf-8")
        with pytest.raises(dev_gpud.GpudError, match="base.env:1"):
            dev_gpud.read_base_env(env)


def test_priority_then_fifo_and_a_bump_goes_first(tmp_path):
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    a = submit(root, measure=5, priority="diag")
    b = submit(root, measure=5)
    c = submit(root, measure=5, priority="fps")
    d = submit(root, measure=5)
    assert [r["id"] for _, r in dev_gpud.load_queue(root)] == [c["id"], b["id"], d["id"], a["id"]]
    assert dev_gpud.bump(root, a["id"])
    assert [r["id"] for _, r in dev_gpud.load_queue(root)][0] == a["id"]
    assert dev_gpud.bump(root, a["id"], "visual")
    assert [r["id"] for _, r in dev_gpud.load_queue(root)] == [c["id"], a["id"], b["id"], d["id"]], "FIFO by queue time"
    assert not dev_gpud.bump(root, "nope")
    with pytest.raises(dev_serve.AskError, match="priority"):
        submit(root, measure=5, priority="urgent")


def test_session_requests_group_by_build_save_and_restart_set(tmp_path):
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    train = worktree(tmp_path / "train")
    other = worktree(tmp_path / "job")
    s = lambda **x: {"build": "train", "save": "house_spawn", "restart": {}, "until": "", "seconds": 0.0, **x}  # noqa
    live = submit(root, measure=5)
    off1 = submit(root, session=s(restart={"VICTORY_R": "0"}))
    on1 = submit(root, session=s(restart={"VICTORY_R": "1"}))
    off2 = submit(root, session=s(restart={"VICTORY_R": "0"}))
    on2 = submit(root, session=s(restart={"VICTORY_R": "1"}))
    job = submit(root, session=s(build=str(other)))
    k_off = dev_gpud.group_key(off1, train)
    assert dev_gpud.group_key(live, train) is None
    assert k_off == dev_gpud.group_key(off2, train) != dev_gpud.group_key(on1, train)
    assert dev_gpud.group_key(job, train)[0].endswith("/job")
    assert dev_gpud.next_group(root, train) == k_off
    assert ids(root, dev_gpud.pick_group(root, k_off, train)) == [off1["id"], off2["id"]], "ABAB: OFF twice in one launch"
    assert ids(root, dev_gpud.pick_live(root, dev_serve.queued(root))) == [live["id"]]
    assert not dev_gpud.session_first(root), "the live request came first"
    (root / "queue" / f"{live['id']}.json").unlink()
    assert dev_gpud.session_first(root)
    for r in (off1, off2):
        (root / "queue" / f"{r['id']}.json").unlink()
    assert dev_gpud.next_group(root, train) == dev_gpud.group_key(on1, train) and on2
    bad = submit(root, session=s(build=str(tmp_path / "nowhere")))
    assert [r["id"] for _, r, _ in dev_gpud.bad_requests(root, train)] == [bad["id"]]


def test_a_snapshot_copies_exe_pdb_and_launcher_once_per_build_and_prunes_old_ones(tmp_path):
    train = worktree(tmp_path / "train")
    bins = dev_gpud.Bins(tmp_path / "bin", train)
    first = bins.for_build(train)
    assert first.name.startswith("train-") and (first / "ready").is_file()
    assert (first / "target" / "release" / "victory.exe").read_bytes() == b"exe1"
    assert (first / "target" / "release" / "victory.pdb").is_file()
    assert (first / "tools" / "lancer_victory.ps1").read_bytes() == b"ps1"
    assert bins.for_build(train) == first and bins.pending() is None
    worktree(train, exe=b"exe2", age_s=5)
    assert bins.pending() is None, "an exe still being linked is not taken"
    assert bins.for_build(train) == first
    worktree(train, exe=b"exe2")
    assert bins.pending() is not None
    second = bins.for_build(train)
    assert second != first and (second / "target" / "release" / "victory.exe").read_bytes() == b"exe2"
    assert first.is_dir(), "the old copy stays until pruned"
    for i in range(5):
        worktree(train, exe=f"exe{i + 3}".encode())
        bins.for_build(train)
    keep = bins.current_train
    gone = dev_gpud.prune(tmp_path / "bin", {first}, n=2)
    assert first.is_dir() and keep.is_dir() and len(gone) == 4
    job = worktree(tmp_path / "jobwt", exe=b"jobexe")
    assert bins.for_build(job).name.startswith("jobwt-")


def test_a_train_build_in_progress_at_start_uses_the_newest_snapshot(tmp_path):
    train = worktree(tmp_path / "train", age_s=5)
    with pytest.raises(dev_gpud.GpudError, match="being built"):
        dev_gpud.Bins(tmp_path / "bin", train).for_build(train)
    worktree(train)
    snap = dev_gpud.Bins(tmp_path / "bin", train).for_build(train)
    worktree(train, exe=b"newer", age_s=5)
    assert dev_gpud.Bins(tmp_path / "bin", train).for_build(train) == snap


def test_recover_answers_requests_left_in_hand(tmp_path):
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    r = submit(root, measure=5)
    taken = root / "queue" / f"{r['id']}.taken"
    os.replace(root / "queue" / f"{r['id']}.json", taken)
    (root / "results" / r["id"]).mkdir()
    (root / "results" / r["id"] / "partial.json").write_text('{"measure": {"fps": 30}}', encoding="utf-8")
    assert dev_gpud.recover(root) == [r["id"]]
    res = json.loads((root / "results" / f"{r['id']}.json").read_text())
    assert not res["ok"] and "gpud stopped" in res["error"] and res["partial"]["measure"]["fps"] == 30
    assert not taken.exists()


def server(tmp_path, root):
    s = dev_serve.Server(root, float("inf"), tmp_path / "snaps", {"log": "x"}, out=lambda line: None)
    s.ready = True
    return s


def test_the_base_session_serves_live_requests_and_gives_way_to_a_session_request(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    s = server(tmp_path, root)
    game = Game(root)
    s.pick = lambda paths: dev_gpud.pick_live(root, paths)
    s.should_end = lambda el: "a session request is next" if dev_gpud.session_first(root) else None
    sess = submit(root, session={"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "",
                                 "seconds": 0.0})
    live = submit(root, sets={"VICTORY_A": "1"}, priority="fps")
    s.feed(window(), 30.0)
    assert s.job.req["id"] == live["id"], "fps live first, the session request waits"
    s.feed(game.answer(), 31.0)
    assert s.job is None
    s.feed("", 32.0)
    assert s.ended["why"] == "a session request is next"
    assert game.answer() and game.seen[-1] == ["exit"]
    assert (root / "queue" / f"{sess['id']}.json").exists() and dev_gpud.next_group(root, train)


def test_a_group_session_defers_its_answers_until_the_launch_ends(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    sess = {"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "world+20",
            "seconds": 0.0}
    a = submit(root, session=sess, measure=5)
    b = submit(root, session={**sess, "until": "world+10"}, grep="fps")
    other = submit(root, measure=5)
    key = dev_gpud.group_key(a, train)
    group = dev_gpud.Group.of(root, key, train)
    assert group.until.conds == [dev_until_cond("world", 20.0)]
    s = server(tmp_path, root)
    game = Game(root)
    s.pick = lambda paths: dev_gpud.pick_group(root, key, train)
    s.defer = group.defer
    s.should_end = lambda el: "group served" if group.done(el) else None
    mon = dev_gpud.Monitor(s, group)
    mon.feed(window(), 30.0)
    mon.feed(game.answer(), 31.0)
    mon.feed(window(), 40.0)
    mon.feed("", 40.5)
    assert s.job.req["id"] == b["id"]
    mon.feed(game.answer() + "2026-11-29T13:00:00Z  INFO x: 25.0 fps, 40.0 ms/frame\n", 41.0)
    assert s.job is None and not (root / "results" / f"{a['id']}.json").exists()
    assert (root / "results" / a["id"] / "partial.json").is_file()
    assert s.ended is None, "until world+20 not reached"
    mon.feed("", 52.0)
    assert s.ended["why"] == "group served"
    assert (root / "queue" / f"{other['id']}.json").exists(), "a live request is not served in a group session"
    ids_done = group.finish({"boot_s": 30.0, "log": "gpud_2.log"})
    assert ids_done == [a["id"], b["id"]]
    ra = json.loads((root / "results" / f"{a['id']}.json").read_text())
    rb = json.loads((root / "results" / b["id"] / "result.json").read_text())
    assert ra["ok"] and ra["session"]["boot_s"] == 30.0 and "measure" in ra
    assert rb["grep"]["lines"] == 1 and "25.0 fps" in (root / "results" / b["id"] / "grep.txt").read_text()
    assert not list((root / "queue").glob("*.taken"))


def dev_until_cond(event, s):
    import dev_until
    return dev_until.Cond(event, s)


def test_unset_and_several_snaps_in_one_request(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    r = submit(root, unset=["VICTORY_B"], snaps=3, settle="none")
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    assert game.seen[0][1:] == ["set VICTORY_B="]
    for i in range(3):
        s.feed("", 32.0 + i)
        game.answer()
        assert game.seen[-1] == ["snap"]
        s.feed(saved(png(tmp_path / "snaps" / f"snap-{i}.png")), 32.5 + i)
    res = json.loads((root / "results" / f"{r['id']}.json").read_text())
    assert res["ok"] and len(res["snaps"]) == 3


def test_ask_submit_returns_an_id_and_wait_and_result_collect_it(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev, "SERVE_DIR", tmp_path / "serve")
    assert dev.main(["ask", "--set", "VICTORY_A=1", "--measure", "5", "--submit", "--priority", "fps"]) == 0
    out = capsys.readouterr().out
    rid = out.strip().splitlines()[-1]
    assert "SUBMITTED" in out and "no gpud alive" in out
    q = json.loads((tmp_path / "serve" / "queue" / f"{rid}.json").read_text())
    assert q["priority"] == "fps" and q["set"] == {"VICTORY_A": "1"}
    assert dev.main(["ask", "--result", rid]) == 2 and "PENDING" in capsys.readouterr().out
    assert dev.main(["ask", "--wait", rid, "--timeout", "0"]) == 2
    assert (tmp_path / "serve" / "queue" / f"{rid}.json").exists(), "--wait never withdraws"
    dev_serve.write_result(tmp_path / "serve", {"id": rid, "ok": True, "measure": {"fps": 30.0}})
    assert dev.main(["ask", "--result", rid]) == 0 and "fps=30.0" in capsys.readouterr().out
    assert dev.main(["ask", "--wait", rid]) == 0
    assert dev.main(["ask", "--restart", "VICTORY_R=1", "--seconds", "30", "--submit"]) == 0
    rid2 = capsys.readouterr().out.strip().splitlines()[-1]
    q2 = json.loads((tmp_path / "serve" / "queue" / f"{rid2}.json").read_text())
    assert q2["session"] == {"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "",
                             "seconds": 30.0}
    assert dev.main(["ask", "--until", "trainer+5", "--submit"]) == 1
    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"pid": 1})
    assert dev.main(["ask", "--restart", "VICTORY_R=1"]) == 1
    assert "needs gpud" in capsys.readouterr().out


def test_gpud_serves_base_then_a_group_then_stops_holding_one_lock(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    train = worktree(tmp_path / "train")
    locks = []

    import contextlib

    @contextlib.contextmanager
    def lock(tag, timeout_s=0.0):
        locks.append(tag)
        yield

    monkeypatch.setattr(dev, "acquire_gpu_lock", lock)
    (root).mkdir(parents=True)
    (root / "base.env").write_text("VICTORY_KEEP=1\n", encoding="utf-8")
    launches = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        assert dev.GPU_LOCK_HELD
        launches.append((overrides, args.save, os.environ["CARGO_TARGET_DIR"], str(args.launcher)))
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        mon = args.monitor
        mon.server.ready = True
        game = Game(root)
        if len(launches) == 1:
            live = submit(root, sets={"VICTORY_A": "1"})
            sess = submit(root, session={"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"},
                                         "until": "", "seconds": 0.0}, measure=0, sets={"VICTORY_A": "0"})
            launches[-1] += (live["id"], sess["id"])
        t = 30.0
        mon.feed(window(), t)
        for _ in range(6):
            t += 1
            mon.feed(game.answer(), t)
            if mon.ended:
                break
        if len(launches) == 3:
            (root / "stop").write_text("stop", encoding="utf-8")
            mon.feed("", t + 1)
        return {"boot_s": 28.0, "fps": 30.0}, 0, 0, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    rc = dev.main(["gpud", "--train", str(train)])
    out = capsys.readouterr().out
    assert rc == 0, out
    assert locks == ["gpud"] and not dev.GPU_LOCK_HELD
    assert len(launches) == 3, out
    base, group, again = launches
    assert base[0]["VICTORY_KEEP"] == "1" and "VICTORY_R" not in base[0]
    assert base[0]["VICTORY_SERVE_DIR"].endswith("inbox") and "RX+@20" in base[0]["VICTORY_PAD_SCRIPT"]
    assert group[0]["VICTORY_R"] == "1" and group[0]["VICTORY_KEEP"] == "1"
    assert base[2].endswith("target") and "bin" in base[2]
    assert Path(base[3]).resolve() == (train / "tools" / "lancer_victory.ps1").resolve(), "the build's own launcher"
    live_id, sess_id = base[4], base[5]
    live = json.loads((root / "results" / f"{live_id}.json").read_text())
    sess = json.loads((root / "results" / f"{sess_id}.json").read_text())
    assert live["ok"] and sess["ok"] and sess["session"]["restart"] == {"VICTORY_R": "1"}
    assert sess["session"]["boot_s"] == 28.0
    assert "DEV gpud PASS launches=3" in out
    st = json.loads((root / "status.json").read_text())
    assert st["state"] == "stopped" and "--stop" in st["stopped"]
    assert any("queue: 0" in line for line in dev_gpud.status_lines(root, train))


def test_gpud_stops_and_fails_the_request_in_hand_on_a_device_removed(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    train = worktree(tmp_path / "train")
    import contextlib
    monkeypatch.setattr(dev, "acquire_gpu_lock", lambda tag, timeout_s=0.0: contextlib.nullcontext())
    seen = {}

    def fake_bench(args, overrides, log_path, snap_dir, what):
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        mon = args.monitor
        mon.server.ready = True
        seen["r"] = submit(root, measure=20)
        seen["later"] = submit(root, measure=20)
        mon.feed(window(), 30.0)
        mon.feed("2026-11-29T13:00:00Z ERROR victory_gpu::host: device removed: hung (0x887A0006)\n", 31.0)
        mon.feed("", 45.0)
        return {"boot_s": 28.0, "died_why": "device_removed"}, 3, 3, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    assert dev.main(["gpud", "--train", str(train)]) == 1
    out = capsys.readouterr().out
    r = json.loads((root / "results" / f"{seen['r']['id']}.json").read_text())
    assert not r["ok"] and "died" in r["error"]
    assert (root / "queue" / f"{seen['later']['id']}.json").exists(), "queued requests stay for later"
    st = json.loads((root / "status.json").read_text())
    assert st["state"] == "stopped" and "tell the coordinator" in st["stopped"]
    assert "DEV gpud FAIL launches=1" in out


def test_a_waiting_test_run_leaves_a_marker_gpud_can_see(tmp_path):
    import dev_throttle
    locks = tmp_path / "locks"
    seen = []

    def sleep(_s):
        seen.append(dev_throttle.card_waiting(locks, pid_alive=lambda pid: True))
        held[0] = False

    held = [True]
    import unittest.mock as mock
    with mock.patch.object(dev_throttle, "held_by_other", lambda lock: held[0]):
        with dev_throttle.card_tests(locks, locks / "gpu.lock", "gate", sleep=sleep, out=lambda line: None, pid=4242):
            assert dev_throttle.card_waiting(locks, pid_alive=lambda pid: True) == []
            assert dev_throttle.card_waiting(locks, pid_alive=lambda pid: True, sub="card_tests") == [4242]
    assert seen == [[4242]]
    (locks / "card_waiting" / "999").write_text("x")
    assert dev_throttle.card_waiting(locks, pid_alive=lambda pid: False) == []
    assert not (locks / "card_waiting" / "999").exists(), "a dead waiter's marker goes"


def test_gpud_lets_waiting_card_tests_run_then_takes_the_card_back(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    train = worktree(tmp_path / "train")
    import contextlib
    held = []

    @contextlib.contextmanager
    def lock(tag, timeout_s=0.0):
        held.append("take")
        yield
        held.append("let go")

    monkeypatch.setattr(dev, "acquire_gpu_lock", lock)
    waiting = tmp_path / "locks" / "card_waiting"
    tick = [0.0]

    def sleep(_s):
        tick[0] += 2.0
        for m in waiting.glob("*"):
            m.unlink()

    monkeypatch.setattr(dev_gpud.time, "sleep", sleep)
    monkeypatch.setattr(dev_gpud.time, "monotonic", lambda: tick[0])
    launches = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        launches.append(held[:])
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        mon = args.monitor
        mon.server.ready = True
        mon.feed(window(), 30.0)
        if len(launches) == 1:
            waiting.mkdir(parents=True)
            (waiting / str(os.getpid())).write_text("gate")
            mon.feed("", 35.0)
            assert mon.server.ended is None, "checked every 10 s"
            mon.feed("", 41.0)
            assert "card tests waiting" in mon.server.ended["why"]
        else:
            (root / "stop").write_text("stop")
            mon.feed("", 31.0)
        return {"boot_s": 28.0}, 0, 0, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    assert dev.main(["gpud", "--train", str(train)]) == 0
    out = capsys.readouterr().out
    assert held == ["take", "let go", "take", "let go"] and len(launches) == 2
    assert "card tests done" in out

def test_direct_game_runs_are_refused_while_gpud_owns_the_card(monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setenv("ANYXBOXX_GPUD_CHECK", "1")
    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"daemon": "gpud", "pid": os.getpid() + 1})
    with pytest.raises(SystemExit) as stop:
        with dev.acquire_gpu_lock("bench"):
            pytest.fail("the lock was taken beside gpud")
    assert stop.value.code == 3
    assert "REFUSED: gpud" in capsys.readouterr().out
    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"daemon": "serve", "pid": os.getpid() + 1})
    assert dev.gpud_owns_card() is None
    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"daemon": "gpud", "pid": os.getpid()})
    assert dev.gpud_owns_card() is None

