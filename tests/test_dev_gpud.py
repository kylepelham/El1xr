"""tools/dev_gpud.py and `dev.py gpud|ask --submit/--wait/--result`: the one GPU owner. The game never starts:
the tests play its side through the log text and the request folder, as test_dev_serve does."""

import json
import os
import shutil
import sys
import time
import types
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_abab  # noqa: E402
import dev_gpud  # noqa: E402
import dev_pair  # noqa: E402
import dev_serve  # noqa: E402
from test_dev_early import window  # noqa: E402
from test_dev_serve import Game, pace, png, saved  # noqa: E402
from test_dev_train import load_dev  # noqa: E402


@pytest.fixture(autouse=True)
def no_commit_floor(monkeypatch):
    """The commit-free watchdog reads this PC's real commit: off unless a test turns it on."""
    monkeypatch.setenv("ANYXBOXX_COMMIT_FLOOR_GB", "0")
    # The fake game logs no frame lines between answers: the render watchdog is off unless a test turns it on.
    monkeypatch.setattr(dev_gpud, "FROZEN_S", float("inf"))


# The setting names the tests' live requests use, as a real exe holds its settings table's names.
NAMES = b"VICTORY_AVICTORY_BVICTORY_CVICTORY_KEEP"


@pytest.fixture(autouse=True)
def _no_group_hold(monkeypatch):
    """Group launches at once unless a test holds them (`GROUP_HOLD_S`)."""
    monkeypatch.setattr(dev_gpud, "GROUP_HOLD_S", 0.0)
    monkeypatch.setattr(dev_gpud, "AGE_S", float("inf"))  # test requests are queued at t=1000: not aged unless a test says


def worktree(path: Path, exe: bytes = b"exe1", launcher: bytes = b"ps1", age_s: float = 3600) -> Path:
    exe_path = dev_gpud.exe_of(path)
    exe_path.parent.mkdir(parents=True, exist_ok=True)
    exe_path.write_bytes(exe + NAMES)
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


def test_a_release_dev_request_launches_its_own_exe_in_its_own_group(tmp_path):
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    train = worktree(tmp_path / "train")
    job = worktree(tmp_path / "job")
    dev_exe = job / "third_party" / "victory" / "target" / "release-dev" / "victory.exe"
    dev_exe.parent.mkdir(parents=True)
    dev_exe.write_bytes(b"dev" + NAMES)
    s = lambda **x: {"build": str(job), "save": "house_spawn", "restart": {}, "until": "", "seconds": 0.0, **x}  # noqa
    rel = submit(root, session=s())
    dev = submit(root, session=s(profile="release-dev"))
    k_rel, k_dev = dev_gpud.group_key(rel, train), dev_gpud.group_key(dev, train)
    assert k_rel != k_dev, "release and release-dev never share a launch"
    assert dev_gpud.key_build(k_rel[0]) == (Path(k_rel[0]), "release")
    assert dev_gpud.key_build(k_dev[0]) == (Path(k_rel[0]), "release-dev")
    bins = dev_gpud.Bins(tmp_path / "bin", train)
    snap = bins.for_build(*dev_gpud.key_build(k_dev[0]))
    assert snap.name.startswith("job-release-dev-")
    assert (snap / "target" / "release" / "victory.exe").read_bytes() == b"dev" + NAMES, "run where release's exe is"
    assert bins.for_build(*dev_gpud.key_build(k_rel[0])) != snap
    assert dev_gpud.stale_build(job, 0.0, "release-dev") is None
    assert "--profile release-dev" in dev_gpud.stale_build(job, time.time() + 60, "release-dev")


def test_a_snapshot_copies_exe_pdb_and_launcher_once_per_build_and_prunes_old_ones(tmp_path):
    train = worktree(tmp_path / "train")
    bins = dev_gpud.Bins(tmp_path / "bin", train)
    first = bins.for_build(train)
    assert first.name.startswith("train-") and (first / "ready").is_file()
    assert (first / "target" / "release" / "victory.exe").read_bytes() == b"exe1" + NAMES
    assert (first / "target" / "release" / "victory.pdb").is_file()
    assert (first / "tools" / "lancer_victory.ps1").read_bytes() == b"ps1"
    assert bins.for_build(train) == first and bins.pending() is None
    worktree(train, exe=b"exe2", age_s=5)
    assert bins.pending() is None, "an exe still being linked is not taken"
    assert bins.for_build(train) == first
    worktree(train, exe=b"exe2")
    assert bins.pending() is not None
    second = bins.for_build(train)
    assert second != first and (second / "target" / "release" / "victory.exe").read_bytes() == b"exe2" + NAMES
    assert first.is_dir(), "the old copy stays until pruned"
    for i in range(5):
        worktree(train, exe=f"exe{i + 3}".encode())
        bins.for_build(train)
    keep = bins.current_train
    gone = dev_gpud.prune(tmp_path / "bin", {first}, n=2)
    assert first.is_dir() and keep.is_dir() and len(gone) == 4
    job = worktree(tmp_path / "jobwt", exe=b"jobexe")
    assert bins.for_build(job).name.startswith("jobwt-")


def test_a_snapshot_carries_the_engine_dll_beside_the_exe_and_a_stale_one_is_named(tmp_path):
    """(quickresume #533) VICTORY_QUICKRESUME_ENGINE=1 runs victory_engine.dll beside victory.exe."""
    build = worktree(tmp_path / "wt")
    plain = dev_gpud.signature(build)
    dll = dev_gpud.exe_of(build).with_name("victory_engine.dll")
    dll.write_bytes(b"engine")
    dll.with_suffix(".pdb").write_bytes(b"engine pdb")
    assert dev_gpud.signature(build) != plain, "the engine is part of the build"
    snap = dev_gpud.snapshot(build, tmp_path / "bin", "wt")
    assert (snap / "target" / "release" / "victory_engine.dll").read_bytes() == b"engine"
    assert (snap / "target" / "release" / "victory_engine.pdb").read_bytes() == b"engine pdb"
    old = time.time() - 7200
    os.utime(dll, (old, old))
    assert "victory_engine.dll is older" in dev_gpud.stale_build(build, time.time() - 3600)


def test_train_flipped_to_release_dev_runs_its_release_dev_exe(tmp_path):
    train = worktree(tmp_path / "train")
    dev_exe = dev_gpud.exe_of(train, "release-dev")
    dev_exe.parent.mkdir(parents=True)
    dev_exe.write_bytes(b"dev" + NAMES)
    old = time.time() - 3600
    os.utime(dev_exe, (old, old))
    bins = dev_gpud.Bins(tmp_path / "bin", train, train_profile="release-dev")
    snap = bins.for_build(train)
    assert (snap / "target" / "release" / "victory.exe").read_bytes() == b"dev" + NAMES
    assert bins.pending() is None
    assert dev_gpud.Bins(tmp_path / "bin2", train).for_build(train) != snap, "release stays the default"


def test_job_worktrees_build_and_ask_release_dev_and_shared_trees_release(tmp_path, monkeypatch):
    import dev_buildprofile
    wt = tmp_path / "AnyXboxX-wt"
    assert dev_buildprofile.default_profile(wt / "somejob") == "release-dev"
    for shared in ("train", "next", "stage"):
        assert dev_buildprofile.default_profile(wt / shared) == "release"
    assert dev_buildprofile.default_profile(tmp_path / "AnyXboxX") == "release"
    dev = load_dev()
    job = worktree(wt / "job")
    head = time.time() - 7200
    assert dev.ask_profile(job, head, None) == ("release", None), "only release is up to date: release"
    dev_exe = dev_gpud.exe_of(job, "release-dev")
    dev_exe.parent.mkdir(parents=True)
    dev_exe.write_bytes(b"dev")
    assert dev.ask_profile(job, head, None) == ("release-dev", None)
    assert dev.ask_profile(job, head, "release") == ("release", None)
    assert dev.ask_profile(job, time.time() + 60, None)[1], "neither up to date: refused"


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
    s.early_s = 0.0
    s.place_check = False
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


def test_a_bumped_session_request_is_not_starved_by_live_requests_behind_it(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    s.pick = lambda paths: dev_gpud.pick_live(root, paths)
    s.should_end = lambda el: "a session request is next" if dev_gpud.session_first(root) else None
    first = submit(root, sets={"VICTORY_A": "1"}, priority="fps")
    s.feed(window(), 30.0)
    assert s.job.req["id"] == first["id"]
    sess = submit(root, session={"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "",
                                 "seconds": 0.0})
    later = submit(root, sets={"VICTORY_B": "1"}, priority="fps")
    assert dev_gpud.bump(root, sess["id"])
    s.feed(game.answer(), 31.0)
    s.feed("", 32.0)
    assert s.ended["why"] == "a session request is next", "the live request behind it must not be taken first"
    assert (root / "queue" / f"{later['id']}.json").exists()


def test_a_bumped_session_request_beats_the_live_wait_rule(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    live = submit(root, sets={"VICTORY_A": "1"})
    sess = submit(root, session={"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "",
                                 "seconds": 0.0})
    ledger = dev_gpud.Ledger()
    late = time.time() + dev_gpud.LIVE_MAX_WAIT_S + 1
    assert dev_gpud.choose(root, train, ledger, now=late) is None, "unbumped: the live request that waited goes first"
    assert dev_gpud.bump(root, sess["id"])
    assert dev_gpud.choose(root, train, ledger, now=late) == dev_gpud.group_key(sess, train)
    assert dev_gpud.pick_live(root, dev_serve.queued(root)) == []
    assert (root / "queue" / f"{live['id']}.json").exists()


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
    def lock(tag, timeout_s=0.0, clear_tests=True):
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
    monkeypatch.setattr(dev, "acquire_gpu_lock", lambda tag, timeout_s=0.0, clear_tests=True: contextlib.nullcontext())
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
    def lock(tag, timeout_s=0.0, clear_tests=True):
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

def test_card_tests_get_the_card_at_most_once_a_gap_while_requests_wait(monkeypatch, tmp_path):
    dev = load_dev()
    monkeypatch.setattr(dev, "SERVE_DIR", tmp_path / "serve")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    import dev_throttle
    monkeypatch.setattr(dev_throttle, "card_waiting",
                        lambda locks, **kw: [4242])
    now = [1000.0]
    monkeypatch.setattr(dev_gpud.time, "monotonic", lambda: now[0])
    monkeypatch.setattr(dev_gpud, "_last_yield", [None])
    queue = tmp_path / "serve" / "queue"
    queue.mkdir(parents=True)
    (queue / "20261130T000000000-x.json").write_text("{}")
    assert dev_gpud.tests_waiting(dev) == [4242], "the first hand-over is at once"
    dev_gpud._last_yield[0] = now[0]
    now[0] += dev_gpud.YIELD_GAP_S - 1
    assert dev_gpud.tests_waiting(dev) == [], "within the gap, while requests wait"
    now[0] += 2
    assert dev_gpud.tests_waiting(dev) == [4242], "after the gap"
    dev_gpud._last_yield[0] = now[0]
    (queue / "20261130T000000000-x.json").unlink()
    assert dev_gpud.tests_waiting(dev) == [4242], "nothing queued: at once"



def card_clock(monkeypatch, timeline):
    """time for _let_tests_run/_drain_card_tests: each sleep is 2 s; `timeline(t) -> (waiting, running)`."""
    tick = [0.0]
    monkeypatch.setattr(dev_gpud.time, "monotonic", lambda: tick[0])
    monkeypatch.setattr(dev_gpud.time, "sleep", lambda s: tick.__setitem__(0, tick[0] + s))
    monkeypatch.setattr(dev_gpud, "_card_pids", lambda dev: timeline(tick[0]))
    monkeypatch.setattr(dev_gpud, "_last_yield", [None])
    return tick


def test_a_hand_over_ends_once_its_cohort_has_started_while_requests_wait(monkeypatch, tmp_path):
    root = tmp_path / "serve"
    submit_at(root, 1.0, script="teleport=1,2,3")
    # 1 and 2 wait at the hand-over, 3 joins at 10 s; 1 starts at 4 s, 2 and 3 at 30 s; 4 asks at 25 s and
    # keeps asking (a stream of gates), 1-3 run until 200 s.

    def timeline(t):
        waiting = [p for p, start in ((1, 4), (2, 30), (3, 30)) if t < start and (p != 3 or t >= 10)]
        waiting += [4] if t >= 25 else []
        running = [p for p, start in ((1, 4), (2, 30), (3, 30)) if start <= t < 200]
        return waiting, running

    tick = card_clock(monkeypatch, timeline)
    lines = []
    dev = types.SimpleNamespace()
    dev_gpud._let_tests_run(dev, root, {}, 1, lines.append)
    assert tick[0] == 30.0, "back as soon as 1-3 have started, not when 4 stops asking"
    assert "card tests [1, 2, 3] started" in lines[-1]
    assert dev_gpud._last_yield[0] == 30.0
    dev_gpud._drain_card_tests(dev, root, {}, 1, lines.append)
    assert tick[0] == 200.0, "the started ones finish before the next launch"
    assert "ended after 170 s" in lines[-1]


def test_with_nothing_queued_a_hand_over_lasts_until_the_card_is_quiet(monkeypatch, tmp_path):
    root = tmp_path / "serve"
    (root / "queue").mkdir(parents=True)

    def timeline(t):
        return ([1] if t < 4 else []) + ([4] if 25 <= t < 40 else []), ([1] if 4 <= t < 60 else [])

    tick = card_clock(monkeypatch, timeline)
    lines = []
    dev_gpud._let_tests_run(types.SimpleNamespace(), root, {}, 1, lines.append)
    assert tick[0] == 66.0 and "card tests done" in lines[-1]
    dev_gpud._drain_card_tests(types.SimpleNamespace(), root, {}, 1, lines.append)
    assert tick[0] == 66.0, "nothing running: no wait"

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


# Round 5: crashes that are not the card's, live fairness, launch caps -----------------------------------------------

SESSION = {"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "", "seconds": 0.0}


def submit_at(root, at, **kw):
    req = dev_serve.make_request(kw.pop("job", "j"), kw.pop("script", None), kw.pop("sets", {}), 0.0,
                                 kw.pop("snap", False), kw.pop("measure", 0.0), 600.0, now=at, **kw)
    dev_serve.queue_request(root, req)
    return req


def result(root, rid):
    return json.loads((root / "results" / f"{rid}.json").read_text())


def test_only_a_reset_hang_or_device_removed_stops_gpud():
    assert dev_gpud.classify_end(True, None, "unhandled_exception_0xc0000005")[0] == "gpu"
    assert dev_gpud.classify_end(False, "hang watch stall 12.0 s", None) == ("gpu", "game ended: hang watch stall 12.0 s")
    assert dev_gpud.classify_end(False, None, "device_removed")[0] == "gpu"
    assert dev_gpud.classify_end(False, None, "host_gpu_failure")[0] == "gpu"
    assert dev_gpud.classify_end(False, None, "unhandled_exception_0xc0000005") == (
        "crash", "game died: unhandled_exception_0xc0000005")
    assert dev_gpud.classify_end(False, None, "exit_1")[0] == "crash"
    assert dev_gpud.classify_end(False, None, "0x8007000E_out_of_memory")[0] == "crash"
    assert dev_gpud.classify_end(False, None, None) == (None, None)


def daemon(tmp_path, monkeypatch, script, dev_out=None):
    """dev.main(["gpud"]) with run_bench played by `script(n, mon, game) -> stats` for launch n (1-based); `dev_out`
    (a list) gets the dev module."""
    import contextlib
    monkeypatch.setattr(dev_serve, "EARLY_S", 0.0)
    dev = load_dev()
    if dev_out is not None:
        dev_out.append(dev)
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    monkeypatch.setattr(dev, "acquire_gpu_lock", lambda tag, timeout_s=0.0, clear_tests=True: contextlib.nullcontext())
    train = worktree(tmp_path / "train")
    launches = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        launches.append({"restart": overrides.get("VICTORY_R"), "cap": args.seconds})
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        mon = args.monitor
        mon.server.ready = True
        stats = script(len(launches), mon, Game(root))
        if len(launches) >= 12:
            (root / "stop").write_text("stop")
        return stats, 51, 51, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    rc = dev.main(["gpud", "--train", str(train)])
    return rc, root, launches


def serve_some(mon, game, t=30.0, n=6):
    mon.feed(window(), t)
    for _ in range(n):
        t += 1
        mon.feed(game.answer(), t)
        if mon.ended:
            break
    return t


def test_a_crash_in_a_group_fails_that_group_once_retries_the_rest_once_and_gpud_carries_on(
        tmp_path, monkeypatch, capsys):
    reqs = {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            # Three requests of one restart set and a live one; the base serves the live one first.
            reqs["live"] = submit_at(root, time.time(), sets={"VICTORY_A": "1"}, settle="none")
            for name in ("a", "b", "c"):
                reqs[name] = submit_at(root, time.time(), session=SESSION, sets={"VICTORY_A": name}, settle="none")
            serve_some(mon, game)
            return {"boot_s": 28.0}
        if n == 2:
            # Group launch: a is served, b is in hand when the game crashes.
            serve_some(mon, game, n=2)
            assert mon.server.job is not None and mon.server.job.req["id"] == reqs["b"]["id"]
            return {"boot_s": 27.0, "died_why": "unhandled_exception_0xc0000005"}
        if n == 3:
            # The retry launch of the same set: c is in hand when it crashes again.
            reqs["d"] = submit_at(root, time.time(), session=SESSION, measure=5)
            mon.feed(window(), 30.0)
            mon.feed("", 31.0)
            assert mon.server.job.req["id"] == reqs["c"]["id"]
            return {"boot_s": 27.0, "died_why": "unhandled_exception_0xc0000005"}
        # Base session again; then stop.
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=2)
        return {"boot_s": 26.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert [x["restart"] for x in launches] == [None, "1", "1", None], "one retry of the crashed set, then base"
    assert result(root, reqs["live"]["id"])["ok"]
    a, b, c, d = (result(root, reqs[k]["id"]) for k in "abcd")
    assert "unhandled_exception_0xc0000005" in b["error"] and "group with" not in b["error"]
    assert a["ok"] and any(f"with {reqs['b']['id']} in hand" in n for n in a["notes"]), "served whole: it stands"
    assert not c["ok"] and "unhandled_exception" in c["error"]
    assert not d["ok"] and "crashed in two launches" in d["error"], "not launched a third time"
    st = json.loads((root / "status.json").read_text())
    assert st["state"] == "stopped" and "--stop" in st["stopped"]
    assert "crashed 1x: carrying on" in out and "crashed 2x: carrying on" in out


def test_the_base_session_crashing_three_times_in_a_row_stops_gpud(tmp_path, monkeypatch, capsys):
    def script(n, mon, game):
        mon.feed(window(), 30.0)
        return {"boot_s": 28.0, "died_why": "exit_1"}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    assert rc == 1 and len(launches) == 3
    assert "crashed 3 times in a row" in json.loads((root / "status.json").read_text())["stopped"]


def test_a_reset_still_stops_gpud(tmp_path, monkeypatch):
    import contextlib
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    monkeypatch.setattr(dev, "acquire_gpu_lock", lambda tag, timeout_s=0.0, clear_tests=True: contextlib.nullcontext())
    train = worktree(tmp_path / "train")
    n = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        n.append(1)
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        return {"boot_s": 28.0, "died_why": "unhandled_exception_0xc0000005"}, 51, 52, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    assert dev.main(["gpud", "--train", str(train)]) == 1 and len(n) == 1
    assert "driver reset (resets 51 -> 52)" in json.loads((root / "status.json").read_text())["stopped"]


def test_a_waiting_live_request_gets_a_base_launch_within_bounds(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    dev_serve.dirs(root)
    ledger = dev_gpud.Ledger()
    now = 10_000.0
    s1 = submit_at(root, now - 100, session=SESSION, priority="fps")
    live = submit_at(root, now - 50, sets={"VICTORY_A": "1"})
    assert dev_gpud.choose(root, train, ledger, now) == dev_gpud.group_key(s1, train), "fps session first"
    assert dev_gpud.choose(root, train, ledger, now + dev_gpud.LIVE_MAX_WAIT_S) is None, "waited 10 min: base"
    ledger.groups_in_row = dev_gpud.MAX_GROUPS_IN_ROW
    assert dev_gpud.choose(root, train, ledger, now) is None, "3 group launches in a row: base"
    ledger.groups_in_row = 0
    (root / "queue" / f"{live['id']}.json").unlink()
    assert dev_gpud.choose(root, train, ledger, now + 9999) == dev_gpud.group_key(s1, train), "no live waits"
    first = submit_at(root, now - 500, sets={"VICTORY_A": "1"}, priority="fps")
    assert dev_gpud.choose(root, train, ledger, now) is None, "a live request first in order: base"
    assert dev_gpud.oldest_live_wait(root, now) == 500 and first


def test_session_requests_streaming_in_do_not_starve_a_live_one(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(dev_gpud, "LIVE_MAX_WAIT_S", 1e9)
    reqs = {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["s1"] = submit_at(root, time.time(), session={**SESSION, "restart": {"VICTORY_R": "1"}}, settle="none")
        elif n == 2:
            # In the first group launch: a live request (diag) and another set's session request (visual) arrive.
            reqs["live"] = submit_at(root, time.time(), sets={"VICTORY_A": "1"}, settle="none", priority="diag")
            reqs["s2"] = submit_at(root, time.time(), session={**SESSION, "restart": {"VICTORY_R": "2"}}, settle="none")
        elif n in (3, 4):
            # Each group launch brings another set's session request, ahead of the live one in serving order.
            reqs[f"s{n}"] = submit_at(root, time.time(), session={**SESSION, "restart": {"VICTORY_R": str(n)}},
                                      settle="none")
        elif n >= 6:
            (root / "stop").write_text("stop")
        serve_some(mon, game)
        return {"boot_s": 28.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    assert rc == 0, capsys.readouterr().out
    assert [x["restart"] for x in launches] == [None, "1", "2", "3", None, "4"], "3 groups in a row, then the base"
    live = result(root, reqs["live"]["id"])
    assert live["ok"] and live["log"].endswith("gpud_5.log")


def test_a_base_session_chosen_for_an_overdue_live_request_serves_it_before_yielding(tmp_path):
    # 2026-11-30 17:18: an fps session request first in order and a visual live request overdue: `choose` picked the
    # base session, whose end check saw the session request first and quit before taking anything, launch after launch.
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    dev_serve.dirs(root)
    ledger = dev_gpud.Ledger()
    now = 10_000.0
    submit_at(root, now - 100, session=SESSION, priority="fps")
    live = submit_at(root, now - dev_gpud.LIVE_MAX_WAIT_S - 60, sets={"VICTORY_A": "1"}, priority="visual")
    assert dev_gpud.session_first(root)
    assert dev_gpud.choose(root, train, ledger, now) is None, "the overdue live request gets the base launch"
    assert not dev_gpud.base_yields(root, train, ledger, now), "and the base session does not end before serving it"
    (root / "queue" / f"{live['id']}.json").unlink()
    assert dev_gpud.base_yields(root, train, ledger, now), "once it is served, the session request is next"


def test_worst_case_and_fit():
    live = {"measure_s": 20, "settle": "none", "snap": True}
    assert dev_gpud.worst_s(live) == dev_serve.SEND_WAIT_S + 20 + 10 + dev_serve.SNAP_WAIT_S
    tp = {"script": "teleport=1,2,3", "settle": "streaming", "measure_s": 20, "snaps": 3}
    assert dev_gpud.worst_s(tp) == (dev_serve.SEND_WAIT_S + 30 + dev_serve.TRAINER_WAIT_S + dev_serve.SETTLE_WAIT_S
                                    + 3 * dev_serve.SNAP_WAIT_S)
    assert dev_gpud.fits(live, 100, 100 + dev_gpud.worst_s(live) + dev_gpud.EXIT_MARGIN_S)
    assert not dev_gpud.fits(live, 101, 100 + dev_gpud.worst_s(live) + dev_gpud.EXIT_MARGIN_S)
    drive = {"script": "teleport=1,2,3@30;teleport=4,5,6@900", "settle": "none", "measure_s": 0, "snaps": 1}
    assert dev_gpud.worst_s(drive) == dev_serve.SEND_WAIT_S + 10 + dev_serve.TRAINER_WAIT_S + 900 + dev_serve.SNAP_WAIT_S
    cap = dev_gpud.group_cap(30, [live, tp], 900)
    assert cap == 30 + 900 + 2 * dev_gpud.BOOT_EST_S + dev_gpud.EXIT_MARGIN_S + dev_gpud.worst_s(live) + dev_gpud.worst_s(tp)


def test_a_request_that_would_not_finish_before_the_cap_waits_for_the_next_launch(tmp_path, monkeypatch, capsys):
    reqs = {}
    caps = []

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), session=SESSION, settle="none", measure=5)
            reqs["b"] = submit_at(root, time.time(), session=SESSION, settle="none", measure=600)
            serve_some(mon, game, n=1)
            return {"boot_s": 28.0}
        if n == 2:
            caps.append(launches_cap[0])
            # The world comes up so late that b no longer fits this launch's cap after a.
            t = launches_cap[0] - dev_gpud.worst_s(reqs["b"]) - dev_gpud.EXIT_MARGIN_S - 5
            mon.feed(window(), t)
            for _ in range(8):
                t += 1
                mon.feed(game.answer(), t)
            assert mon.ended and mon.ended["why"] == "group served"
            assert (root / "queue" / f"{reqs['b']['id']}.json").exists(), "b not taken: it would hit the cap"
            return {"boot_s": 28.0}
        if n == 3:
            assert mon.server.job is None
            t = serve_some(mon, game, n=2)
            assert mon.server.job.req["id"] == reqs["b"]["id"]
            for t in range(int(t) + 1, int(t) + 620, 5):
                mon.feed(game.answer(), float(t))
                if mon.ended:
                    break
            assert mon.ended and mon.ended["why"] == "group served"
            return {"boot_s": 28.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 28.0}

    launches_cap = []
    real = dev_gpud.group_cap
    monkeypatch.setattr(dev_gpud, "group_cap", lambda *a: launches_cap.insert(0, real(*a)) or launches_cap[0])
    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    assert rc == 0, capsys.readouterr().out
    assert result(root, reqs["a"]["id"])["ok"]
    rb = result(root, reqs["b"]["id"])
    assert rb["ok"] and rb["log"].endswith("gpud_3.log"), rb
    assert [x["restart"] for x in launches][:3] == [None, "1", "1"]


def test_a_live_request_too_long_for_any_base_launch_is_refused_not_left_waiting(tmp_path):
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    long = submit_at(root, 1.0, sets={"VICTORY_A": "1"}, settle="none", measure=4000)
    ok = submit_at(root, 2.0, sets={"VICTORY_A": "1"}, settle="none", measure=20)
    assert [r["id"] for _, r in dev_gpud.too_long(root, 3600 + 300)] == [long["id"]] and ok


def test_a_live_request_for_a_setting_the_build_lacks_waits_for_a_train_build_that_knows_it(
        tmp_path, monkeypatch, capsys):
    reqs = {}

    def script(n, mon, game):
        root = mon.server.root
        train = tmp_path / "train"
        if n == 1:
            reqs["new"] = submit_at(root, time.time() - 50, sets={"VICTORY_NEW": "1"}, settle="none")
            reqs["a"] = submit_at(root, time.time(), sets={"VICTORY_A": "1"}, settle="none")
            t = serve_some(mon, game)
            assert result(root, reqs["a"]["id"])["ok"], "the known one is served at once"
            held = json.loads((root / "queue" / f"{reqs['new']['id']}.json").read_text())
            assert held["deferred"]["unknown"] == ["VICTORY_NEW"] and held["queued_at"] == reqs["new"]["queued_at"]
            assert not (root / "results" / f"{reqs['new']['id']}.json").exists()
            status = "\n".join(dev_gpud.status_lines(root, train))
            assert "deferred (waiting for a train build that knows their settings): 1" in status
            assert f"{reqs['new']['id']} j unknown VICTORY_NEW" in status
            assert dev_gpud.etas(root, None, train) == [], "not counted as queued work"
            mon.feed("", t + 5)
            assert mon.ended is None, "idle base session, no newer build: it carries on"
            worktree(train, exe=b"exe2VICTORY_NEW")
            mon.feed("", t + 40)
            assert "knows the settings of deferred request(s)" in mon.ended["why"]
            return {"boot_s": 28.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game)
        return {"boot_s": 27.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0 and len(launches) == 2, out
    r = result(root, reqs["new"]["id"])
    assert r["ok"] and "deferred" not in r, "served on the new train build"
    assert "does not know VICTORY_NEW" in out and "queued again" in out


def test_a_refusal_for_an_unknown_setting_defers_the_request_off_that_build(tmp_path, monkeypatch, capsys):
    reqs = {}

    def script(n, mon, game):
        root = mon.server.root
        # The exe holds VICTORY_ZZ, so the name check passes VICTORY_Z; the game refuses it.
        exe = Path(mon.server.facts["session"]["bin"]) / "target" / "release" / "victory.exe"
        exe.write_bytes(exe.read_bytes() + b"VICTORY_ZZ")
        reqs["z"] = submit_at(root, time.time(), sets={"VICTORY_Z": "1"}, settle="none")
        game = Game(root, refuse=("set VICTORY_Z",), why="line 1: no setting is called VICTORY_Z")
        (root / "stop").write_text("stop")
        serve_some(mon, game)
        return {"boot_s": 28.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    path = root / "queue" / f"{reqs['z']['id']}.json"
    held = json.loads(path.read_text())
    bin_name = held["deferred"]["bin"]
    assert held["deferred"]["refused_in"] == [bin_name] and held["deferred"]["unknown"] == ["VICTORY_Z"]
    assert not (root / "results" / f"{reqs['z']['id']}.json").exists() and not path.with_suffix(".taken").exists()
    assert "refused VICTORY_Z (unknown)" in out
    known = dev_gpud.Known()
    exe = root / "bin" / bin_name / "target" / "release" / "victory.exe"
    assert dev_gpud.release_deferred(root, exe, bin_name, known) == ([], []), "not again on the build that refused"
    assert dev_gpud.release_deferred(root, exe, "train-newer", known) == ([reqs["z"]["id"]], [])
    assert "deferred" not in json.loads(path.read_text())
    dev_gpud.defer(root, path, json.loads(path.read_text()), ["VICTORY_Z"], "train-x")
    assert dev_gpud.release_deferred(root, tmp_path / "none.exe", "train-y", known,
                                     now=time.time() + dev_gpud.DEFER_MAX_S + 1) == ([], [reqs["z"]["id"]])
    assert "no train build knew VICTORY_Z" in result(root, reqs["z"]["id"])["error"] and not path.exists()


def test_a_refusal_for_a_known_setting_or_a_mix_still_fails():
    called = "set VICTORY_Z=1: line 1: no setting is called VICTORY_Z"
    assert dev_gpud.only_unknown({"refused": [called]}) == ["VICTORY_Z"]
    assert dev_gpud.only_unknown({"refused": [called, "set VICTORY_A=1: VICTORY_A is Restart, not Live"]}) == []
    assert dev_gpud.only_unknown({}) == []


def test_a_group_whose_launches_serve_nothing_twice_is_failed_not_relaunched(tmp_path, monkeypatch, capsys):
    reqs = {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), session=SESSION, settle="none")
            reqs["b"] = submit_at(root, time.time(), session=SESSION, measure=5)
            serve_some(mon, game)
            return {"boot_s": 28.0}
        if n in (2, 3):
            return {}  # the world never comes: the cap ends the launch with nothing served
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=2)
        return {"boot_s": 26.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert [x["restart"] for x in launches] == [None, "1", "1", None], "two empty launches, then the base"
    for k in "ab":
        r = result(root, reqs[k]["id"])
        assert not r["ok"] and "served no request in 2 launches in a row" in r["error"]
        assert "gpud_2.log" in r["error"] and "gpud_3.log" in r["error"]
    assert "served nothing (cap)" in out and "1x in a row" in out and "2x in a row" in out


def test_a_worktree_exe_older_than_its_last_commit_is_refused(tmp_path):
    exe = dev_gpud.exe_of(tmp_path)
    assert "does not exist" in dev_gpud.stale_build(tmp_path, 0.0)
    exe.parent.mkdir(parents=True)
    exe.write_bytes(b"MZ")
    os.utime(exe, (1000.0, 1000.0))
    assert dev_gpud.stale_build(tmp_path, 999.0) is None
    assert "older than" in dev_gpud.stale_build(tmp_path, 1001.0)


def test_a_base_session_busy_with_live_asks_still_hands_the_card_to_waiting_tests(tmp_path, monkeypatch, capsys):
    gate = {"waiting": False, "handed": 0}
    monkeypatch.setattr(dev_gpud, "tests_waiting", lambda dev: [4242] if gate["waiting"] else [])

    def let_run(*a):
        gate["handed"] += 1
        gate["waiting"] = False

    monkeypatch.setattr(dev_gpud, "_let_tests_run", let_run)
    monkeypatch.setattr(dev_gpud, "_drain_card_tests", lambda *a: None)
    ids = []

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            ids.extend(submit_at(root, time.time() + i, sets={"VICTORY_A": "1"}, settle="none")["id"] for i in range(200))
            mon.feed(window(), 30.0)
            t = 30.0
            while not mon.ended and t < 400:
                t += 1
                gate["waiting"] = t >= 100
                mon.feed(game.answer(), t)
            assert mon.ended and "card tests waiting" in mon.ended["why"], mon.ended
            assert t >= 30 + dev_gpud.TESTS_MIN_UP_S and t < 30 + dev_gpud.TESTS_MIN_UP_S + 30, t
            assert mon.server.served, "it served live asks first"
            return {"boot_s": 28.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 27.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    assert rc == 0 and len(launches) == 2 and gate["handed"] == 1, capsys.readouterr().out
    assert len(list((root / "queue").glob("*.json"))) > 40, "asks were still queued when it handed over"


def test_a_launch_refused_for_want_of_ram_is_tried_again_not_counted_as_a_crash(tmp_path, monkeypatch, capsys):
    import dev_throttle
    monkeypatch.setattr(dev_gpud, "RAM_POLL_S", 0.001)
    monkeypatch.setattr(dev_gpud, "HEARTBEAT_S", 0.01)
    monkeypatch.setattr(dev_throttle, "game_phys_gb", lambda: 8.0)
    polls = []
    marker = []

    def phys():
        polls.append(1)
        marker.append(dev_throttle.gpud_wants_ram(tmp_path / "locks"))
        return 3.1 if len(polls) % 3 else 9.0
    monkeypatch.setattr(dev_throttle, "phys_free_gb", phys)
    devs, reqs = [], {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), session=SESSION, settle="none")
        if n <= 4:
            raise devs[0].RoomRefused("gpud refused: PC free RAM 3.1 GB is under 8 GB")
        if n == 5:
            serve_some(mon, game)
            return {"boot_s": 28.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 27.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script, devs)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert result(root, reqs["a"]["id"])["ok"], "four refusals, then served"
    assert "crashed" not in out and "served nothing" not in out
    assert out.count("not started (gpud refused: PC free RAM") == 4
    assert len(polls) == 12 and out.count("free RAM after") == 4, "relaunched the poll RAM crossed 8 GB, not 30 s on"
    w = next(m for m in marker if m)
    assert w["need_gb"] == 8.0 and w["free_gb"] == 3.1 and w["queued"] == 1, "builds saw gpud waiting for RAM"


def test_status_stays_fresh_while_a_launch_makes_room_and_boots(tmp_path):
    from test_dev_serve import server as serve_server
    s, _ = serve_server(tmp_path)
    mon = dev_gpud.Monitor(s, None)
    status = tmp_path / "serve" / "status.json"
    s.clock = lambda: time.monotonic_ns()  # `updated` moves on every write

    def until(pred, what):
        """Waits (up to 30 s, the gate runs pytest beside builds) for `pred(status)`; no fixed sleeps."""
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            st = dev_serve.read_json(status)
            if st is not None and pred(st):
                return st
            time.sleep(0.005)
        raise AssertionError(what)

    with dev_gpud.heartbeat(mon, every_s=0.01):
        first = until(lambda st: st["state"] == "starting", "the heartbeat writes 'starting'")
        until(lambda st: st["updated"] > first["updated"], "rewritten while nothing is fed")
        mon.feed("mapped at 0x0\n", 1.0)
        until(lambda st: st["state"] == "boot", "the server's own status from the first text")
    # The heartbeat has stopped: every later read (each retried while a write renames over it, `until`) says boot.
    for _ in range(5):
        assert until(lambda st: True, "status.json readable")["state"] == "boot", "no 'starting' after it"


def test_gpud_taking_the_card_back_lets_handed_over_tests_finish_and_stops_only_hangers(tmp_path, monkeypatch):
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    monkeypatch.setattr(dev, "SERVE_DIR", tmp_path / "serve")
    monkeypatch.setattr(dev, "builds_free", lambda: False)
    cleared = []
    monkeypatch.setattr(dev.dev_throttle, "clear_card_tests", lambda d, tag, out=None: cleared.append(tag))
    with dev.acquire_gpu_lock("gpud", timeout_s=1.0, clear_tests=False):
        pass
    assert cleared == [], "gpud's take-back does not stop the runs it handed the card to"
    with dev.acquire_gpu_lock("bench:x", timeout_s=1.0):
        pass
    assert cleared == ["bench:x"]
    import dev_throttle
    monkeypatch.setattr(dev_throttle, "clear_card_tests", lambda d, tag, out=None: cleared.append(tag))
    dev_serve.dirs(tmp_path / "serve")
    tick = card_clock(monkeypatch, lambda t: ([], [77]))
    dev_gpud._drain_card_tests(dev, tmp_path / "serve", {}, 1, lambda line: None)
    assert tick[0] >= dev_gpud.DRAIN_MAX_S and cleared == ["bench:x", "gpud"], "a run past the drain cap is stopped"
    cleared.clear()
    card_clock(monkeypatch, lambda t: ([], [77] if t < 20 else []))
    dev_gpud._drain_card_tests(dev, tmp_path / "serve", {}, 1, lambda line: None)
    assert cleared == [], "one that ends in time is not"


def test_a_request_whose_build_or_until_went_bad_cannot_crash_group_of(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    job = worktree(tmp_path / "job")
    good = submit(root, session={**SESSION, "build": str(job)})
    bad_until = submit(root, session={**SESSION, "build": str(job), "until": "world+5"})
    path = root / "queue" / f"{bad_until['id']}.json"
    path.write_text(json.dumps({**bad_until, "session": {**bad_until["session"], "until": "nonsense+5"}}))
    gone = worktree(tmp_path / "gone")
    vanished = submit(root, session={**SESSION, "build": str(gone)})
    key = dev_gpud.group_key(good, train)
    shutil.rmtree(gone)
    group = dev_gpud.Group.of(root, key, train)
    assert group.until is None
    bad = {r["id"] for _, r, _ in dev_gpud.bad_requests(root, train)}
    assert bad == {bad_until["id"], vanished["id"]}


def test_old_snapshots_are_pruned_at_each_session_boundary_not_only_at_exit(tmp_path, monkeypatch):
    def script(n, mon, game):
        if n >= 7:
            (mon.server.root / "stop").write_text("stop")
        else:
            worktree(tmp_path / "train", exe=f"exe{n + 10}".encode())
            mon.server.ended = {"how": "until", "why": "test", "at_s": 1.0}
        return {"boot_s": 1.0}

    monkeypatch.setattr(dev_gpud, "STABLE_S", 0.0)
    sizes = []
    real_prune = dev_gpud.prune

    def prune(bin_root, keep, n=dev_gpud.KEEP_BINS):
        gone = real_prune(bin_root, keep, n)
        sizes.append(len([p for p in bin_root.glob("*") if (p / "ready").is_file()]))
        return gone

    monkeypatch.setattr(dev_gpud, "prune", prune)
    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    assert rc == 0 and len(launches) == 7
    assert len(sizes) >= 7 and max(sizes) <= dev_gpud.KEEP_BINS

# In-request ABAB (`ask --abab`, tools/dev_abab.py) ---------------------------------------------------------------------


def abab_req(root, spec="VICTORY_A=0,1", segments=4, segment_s=10.0, **kw):
    import dev_abab
    return submit(root, abab=dev_abab.parse_spec(spec, segments, segment_s), **kw)


TRAINER_OK = "2026-11-29T13:00:00Z  INFO x: trainer script: teleport=1,2,3 ok at_s=1 (landed)\n"
DS = "2026-11-29T13:00:00Z  INFO victory_hle::modules::dstorage: dstorage: last 5.0 s: 10 reads mb_per_s={mbs}\n"


def test_abab_specs_live_switches_only_and_its_worst_case():
    import dev_abab
    spec = dev_abab.parse_spec("VICTORY_A=0,1")
    assert spec == {"name": "VICTORY_A", "values": ["0", "1"], "segments": 6, "segment_s": 12.0, "drop_s": 5.0}
    assert dev_abab.parse_spec("VICTORY_PIN=1,2,3|4,5,6", 6, 30)["values"] == ["1,2,3", "4,5,6"]
    assert dev_abab.parse_spec("VICTORY_A=,1")["values"] == ["", "1"], "an empty A is the launch's own value"
    for text, seg, seg_s, why in (("VICTORY_A=1", 4, 20, "two different"), ("VICTORY_A=1,1", 4, 20, "two different"),
                                  ("FOO=0,1", 4, 20, "VICTORY_NAME"), ("VICTORY_A=0,1", 1, 20, "--segments"),
                                  ("VICTORY_A=0,1", 4, 9, "at least 10")):
        with pytest.raises(dev_abab.AbabError, match=why):
            dev_abab.parse_spec(text, seg, seg_s)
    kinds = {"VICTORY_A": "Live", "VICTORY_R": "Restart", "VICTORY_S": "Retranslate"}
    dev_abab.check_live("VICTORY_A", [None, kinds])
    # A name no table knows is left to the game (it refuses a non-Live set); the job's own table comes first.
    dev_abab.check_live("VICTORY_NEW", [kinds, None])
    dev_abab.check_live("VICTORY_R", [{"VICTORY_R": "Live"}, kinds])
    with pytest.raises(dev_abab.AbabError, match=r"Apply::Restart .*--restart VICTORY_R="):
        dev_abab.check_live("VICTORY_R", [None, kinds])
    with pytest.raises(dev_abab.AbabError, match="shader/pipeline cache key"):
        dev_abab.check_live("VICTORY_S", [kinds])
    req = {"measure_s": 0, "settle": "none", "snap": True, "abab": spec}
    assert dev_gpud.worst_s(req) == (dev_serve.SEND_WAIT_S + 10 + dev_serve.SNAP_WAIT_S
                                     + 9 * (20 + dev_serve.SNAP_WAIT_S)), "6 segments, a warm-up and 2 more"
    assert dev_gpud.estimate_s(req) > 6 * 12
    with pytest.raises(dev_serve.AskError, match="leave out --measure"):
        dev_serve.make_request("j", None, {}, 0, True, 20, 600, abab=spec)
    with pytest.raises(dev_serve.AskError, match="--set, --unset or --restart"):
        dev_serve.make_request("j", None, {"VICTORY_A": "1"}, 0, True, 0, 600, abab=spec)
    with pytest.raises(dev_serve.AskError, match="one PNG per segment"):
        dev_serve.make_request("j", None, {}, 0, False, 0, 600, snaps=3, abab=spec)


def test_an_abab_request_settles_once_then_flips_the_switch_each_segment(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    r = abab_req(root, script="teleport=1,2,3", snap=True, grep="my counter")
    assert r["set"] == {"VICTORY_A": "0"} and r["settle"] == "streaming"
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    assert game.seen[0] == [f"mark request {r['id']} begin", "set VICTORY_A=0", "script teleport=1,2,3"]
    s.feed(TRAINER_OK, 32.0)
    for t, mbs in ((37.0, 90.0), (42.0, 10.0), (47.0, 9.0)):
        s.feed(DS.format(mbs=mbs), t)
    assert s.job.phase == "abab", "one settle, then the segments"
    st = json.loads((root / "status.json").read_text())
    assert "abab" in st["features"]
    t = 47.0
    for i in range(4):
        fps, p99 = (30.0, 50.0) if i % 2 == 0 else (40.0, 60.0)
        s.feed(game.answer(), t + 1)
        s.feed(pace(fps=99.0), t + 3)
        s.feed(pace(fps=fps, p99=p99) + "2026-11-29T13:00:00Z  INFO x: my counter 7\n", t + 6)
        s.feed(pace(fps=fps, p99=p99, over=i), t + 9)
        s.feed("", t + 10)
        game.answer()
        assert game.seen[-1] == ["snap"]
        s.feed(saved(png(tmp_path / "snaps" / f"snap-{i}.png")), t + 11)
        t += 11
    assert s.job is None
    game.answer()
    marks = [x for x in game.seen if x[0].startswith(f"mark request {r['id']} segment")]
    assert marks == [[f"mark request {r['id']} segment 1 VICTORY_A=0"],
                     [f"mark request {r['id']} segment 2 VICTORY_A=1", "set VICTORY_A=1"],
                     [f"mark request {r['id']} segment 3 VICTORY_A=0", "set VICTORY_A=0"],
                     [f"mark request {r['id']} segment 4 VICTORY_A=1", "set VICTORY_A=1"]]
    assert game.seen[-1] == ["set VICTORY_A="], "the switch goes back after the request"
    res = result(root, r["id"])
    assert res["ok"] and res["settled"] and res["phases_s"]["settle"] == 15.0 and "abab" in res["phases_s"]
    ab = res["abab"]
    assert [(x["side"], x["value"], x["measure"]["windows"], x["grep"]) for x in ab["segments"]] == [
        ("A", "0", 2, 1), ("B", "1", 2, 1), ("A", "0", 2, 1), ("B", "1", 2, 1)], "the drop leaves out the 99 fps window"
    assert ab["sides"]["A"]["fps"] == 30.0 and ab["sides"]["B"]["fps"] == 40.0
    assert ab["sides"]["B-A"] == {"fps": 10.0, "fps_pct": 33.3, "p50_ms": 0.0, "p99_ms": 10.0, "over100": 2,
                                  "over100_per_min": 6.0, "grep": 0, "fps_within_spread": False}
    assert ab["verdict"]["verdict"] == "KEEP" and ab["verdict"]["n"] == 2 and not ab["warmup"]
    assert len(res["snaps"]) == 4 and all(Path(p).is_file() for p in res["snaps"])
    assert Path(res["snaps"][1]).name.startswith("seg2B-") and res["picture"] == "clear"
    table = (root / "results" / r["id"] / "abab.txt").read_text()
    assert table.splitlines() == ab["table"] and "B-A: fps +10.0" in table
    grep = (root / "results" / r["id"] / "grep.txt").read_text().splitlines()
    assert grep[0].startswith("[segment 1 A VICTORY_A=0] ") and grep[1].startswith("[segment 2 B VICTORY_A=1] ")
    line = dev_serve.result_fields(res)
    assert ("abab=VICTORY_A segments=4 verdict=KEEP paired=+28.8%[+28.8,+28.8] se=0.0% A_fps=30.0 B_fps=40.0 "
            "dfps=+10.0") in line
    assert "verdict: KEEP paired +28.8%" in table


def _seg(side, fps, dropped=None, noisy=False, picture="clear", secs=10.0):
    return {"side": side, "value": "0" if side != "B" else "1", "measure": {"windows": 2, "secs": secs, "fps": fps,
            "p50_ms": 30.0, "p99_ms": 50.0, "p99_med_ms": 40.0, "max_ms": 60.0, "over100": 0},
            "dropped": dropped, "noisy": noisy, "picture": picture, "grep": 0}


def test_abab_verdict_is_the_paired_test_with_a_95_interval():
    segs = [_seg(s, f) for s, f in zip("ABABABAB", (30, 33, 30.5, 33.2, 29.8, 32.6, 30.1, 33.4))]
    v = dev_abab.verdict(segs, dev_abab.sides(segs))
    assert v["verdict"] == "KEEP" and v["n"] == 4 and 8 < v["mean_pct"] < 11
    lo, hi = v["ci95_pct"]
    assert 0 < lo < v["mean_pct"] < hi, "the interval holds the mean and clears zero"
    # A 1% change in 8 segments is not a KEEP: under the 5.5% live floor.
    small = [_seg(s, f) for s, f in zip("ABABABAB", (30, 30.3, 30.1, 30.4, 29.9, 30.2, 30, 30.3))]
    assert dev_abab.verdict(small, dev_abab.sides(small))["verdict"] == "INCONCLUSIVE"
    slower = [_seg(s, f) for s, f in zip("ABABABAB", (33, 30, 33.5, 30.2, 32.8, 29.9, 33.1, 30))]
    assert dev_abab.verdict(slower, dev_abab.sides(slower))["verdict"] == "DROP"
    # Wide same-side spread: the mean clears the floor but not twice its standard error.
    wild = [_seg(s, f) for s, f in zip("ABABABAB", (30, 40, 30, 28, 30, 39, 30, 29))]
    assert dev_abab.verdict(wild, dev_abab.sides(wild))["verdict"] == "INCONCLUSIVE"


def test_abab_verdict_invalid_without_two_brackets_and_noisy_segments_left_out():
    unmeasured = [_seg("A", 30), {**_seg("B", 0), "measure": {"windows": 0}}, _seg("A", 30), _seg("B", 36)]
    v = dev_abab.verdict(unmeasured, dev_abab.sides(unmeasured))
    assert v["verdict"] == "INVALID" and "1 B segment" in v["why"][0]
    segs = [_seg(s, f, noisy=(i == 3)) for i, (s, f) in enumerate(zip("ABABAB", (30, 33, 30, 20, 30, 33)))]
    v = dev_abab.verdict(segs, dev_abab.sides(segs))
    assert v["n"] == 2 and v["mean_pct"] > 9, "the noisy B (20 fps) is not judged"
    assert any("1 segment(s) left out" in w for w in v["why"])
    # The warm-up is neither side nor bracket.
    warm = [_seg("W", 10)] + [_seg(s, f) for s, f in zip("ABAB", (30, 33, 30, 33))]
    assert dev_abab.sides(warm)["A"]["segments"] == 2 and dev_abab.paired(warm)["n"] == 2


def test_abab_keep_refused_when_b_drops_more_draws_or_looks_dark():
    segs = [_seg(s, f, dropped=(0.0 if s == "A" else 12.0)) for s, f in zip("ABABABAB", (30, 33) * 4)]
    sides = dev_abab.sides(segs)
    assert sides["B-A"]["dropped"] == 12.0
    v = dev_abab.verdict(segs, sides)
    assert v["verdict"] == "INCONCLUSIVE" and "drops more draws" in v["why"][-1]
    same = [_seg(s, f, dropped=0.2) for s, f in zip("ABABABAB", (30, 33) * 4)]
    assert dev_abab.verdict(same, dev_abab.sides(same))["verdict"] == "KEEP"
    dark = [_seg(s, f, picture=("dark" if s == "B" else "clear")) for s, f in zip("ABABABAB", (30, 33) * 4)]
    assert dev_abab.verdict(dark, dev_abab.sides(dark))["verdict"] == "INCONCLUSIVE"


def test_abab_flip_records_warmup_drops_and_load_per_segment():
    spec = {**dev_abab.parse_spec("VICTORY_A=0,1", 2, 10), "warmup": True}
    f = dev_abab.Flip(spec)
    seg = f.start(0.0, 1)
    assert seg.side == "W" and seg.value == "0" and f.more
    f.dropped(9.0, 6.0)
    f.load(18.0, 7.0)
    f.state = "snap"
    seg = f.start(12.0, 2)
    assert seg.side == "A" and seg.value == "0"
    f.dropped(0.0, 13.0)
    f.dropped(1.0, 18.0)
    f.load(2.5, 19.0)
    seg = f.start(24.0, 3)
    assert seg.side == "B" and seg.value == "1" and not f.more
    f.load(19.0, 30.0)
    res = f.result()
    assert res["warmup"] and [s["side"] for s in res["segments"]] == ["W", "A", "B"]
    assert res["segments"][1]["dropped"] == 1.0, "only lines inside the measured part (not 13 s, 1 s after the change)"
    assert res["segments"][1]["noisy"] and res["segments"][1]["others_cores"] == 2.5, "15.5 cores off the median 18"
    assert not res["segments"][2]["noisy"], "steady build load hits both sides: judged"
    assert any("machine loaded throughout (other programs 18.0 cores" in w for w in res["verdict"]["why"])
    assert res["verdict"]["verdict"] == "INVALID"
    assert any(r.endswith("warm-up") for r in res["table"]) and any(r.endswith("noisy") for r in res["table"])


def test_an_abab_window_with_a_long_frame_logged_late_goes_to_the_segment_it_began_in():
    import dev_abab
    f = dev_abab.Flip(dev_abab.parse_spec("VICTORY_A=0,1", 6, 20))
    first = f.start(10.0, 1)
    assert f.window((150, 5.0, 30.0, 33.0, 40.0, 50.0, 60.0, 0, 5000), 20.0) is None
    f.state = "snap"
    stall = (40, 6.9, 5.8, 33.0, 40.0, 50.0, 5845.0, 1, 5000)
    assert f.window(stall, 31.0) is first, "logged 1 s after its segment's end: still the segment's"
    second = f.start(32.0, 2)
    assert f.window((150, 5.0, 30.0, 33.0, 40.0, 50.0, 60.0, 0, 5000), 34.0) is None, "short frames: dropped as before"
    assert f.window((10, 7.0, 1.4, 33.0, 40.0, 900.0, 1450.0, 1, 5000), 35.0) is first, "began in the first segment"
    assert f.window((10, 2.0, 5.0, 33.0, 40.0, 900.0, 1450.0, 1, 5000), 35.0) is second
    assert [len(first.windows), first.late, len(second.windows), second.late] == [3, 2, 1, 1]
    assert f.result()["segments"][0]["late_windows"] == 2


def test_an_abab_change_the_game_refuses_fails_the_request_with_the_segments_so_far(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root, refuse=("set VICTORY_A=1",), why="VICTORY_A is Restart, not Live")
    r = abab_req(root, segments=2, snap=False)
    assert r["settle"] == "none"
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    assert s.job.phase == "abab"
    s.feed(game.answer(), 32.0)
    s.feed("", 41.0)
    s.feed(game.answer(), 42.0)
    assert game.seen[-1] == [f"mark request {r['id']} segment 2 VICTORY_A=0", "set VICTORY_A=0"], "warm-up, then A"
    s.feed("", 52.0)
    log = game.answer()
    assert game.seen[-1] == [f"mark request {r['id']} segment 3 VICTORY_A=1", "set VICTORY_A=1"]
    s.feed(log, 53.0)
    res = result(root, r["id"])
    assert not res["ok"] and "refused in segment 3" in res["error"] and "Restart, not Live" in res["error"]
    assert len(res["abab"]["segments"]) == 3 and res["snaps"] == []
    game.answer()
    assert game.seen[-1] == ["set VICTORY_A="]


def test_ask_abab_queues_one_request_and_refuses_restart_switches_and_old_servers(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev, "SERVE_DIR", tmp_path / "serve")
    monkeypatch.setattr(dev.dev_warm, "apply_kinds",
                        lambda root: {"VICTORY_A": "Live", "VICTORY_R": "Restart", "VICTORY_S": "Retranslate"})
    assert dev.main(["ask", "--abab", "VICTORY_A=0,1", "--teleport=1,2,3", "--segment-s", "15", "--submit"]) == 0
    rid = capsys.readouterr().out.strip().splitlines()[-1]
    q = json.loads((tmp_path / "serve" / "queue" / f"{rid}.json").read_text())
    assert q["abab"] == {"name": "VICTORY_A", "values": ["0", "1"], "segments": 6, "segment_s": 15.0, "drop_s": 5.0}
    assert q["set"] == {"VICTORY_A": "0"} and q["snap"] and q["settle"] == "streaming"
    for argv, why in ((["--abab", "VICTORY_R=0,1"], "Apply::Restart"),
                      (["--abab", "VICTORY_S=0,1"], "shader/pipeline"),
                      (["--abab", "VICTORY_A=0,1", "--measure", "20"], "leave out --measure"),
                      (["--abab", "VICTORY_A=1,1"], "two different values"),
                      (["--abab", "VICTORY_A=0,1", "--segment-s", "5"], "at least 10"),
                      (["--abab", "VICTORY_A=0,1", "--set", "VICTORY_A=1"], "--set")):
        assert dev.main(["ask", *argv, "--submit"]) == 1, argv
        assert why in capsys.readouterr().out, argv
    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"pid": 7, "daemon": "gpud"})
    assert dev.main(["ask", "--abab", "VICTORY_A=0,1", "--submit"]) == 1
    assert "predates --abab" in capsys.readouterr().out
    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"pid": 7, "daemon": "gpud", "features": ["abab"]})
    assert dev.main(["ask", "--abab", "VICTORY_A=0,1", "--submit"]) == 0


# Settle: the 45 s cap and the same spot ---------------------------------------------------------------------------


def test_placement_takes_scripts_that_only_place_the_player():
    assert dev_serve.placement("teleport=1,2,3@2;time=12:00;weather=clear") == "teleport=1,2,3;time=12:00;weather=clear"
    assert dev_serve.placement("spot=airport") == "spot=airport"
    assert dev_serve.placement("time=12:00") is None, "no teleport: nothing to skip"
    assert dev_serve.placement("teleport=1,2,3;vehicle=adder") is None, "a car moves on"
    assert dev_serve.placement(None) is None
    assert dev_serve.SETTLE_WAIT_S == 45.0


QUIET = [(7.0, DS.format(mbs=90.0)), (12.0, DS.format(mbs=10.0)), (17.0, DS.format(mbs=9.0))]


def test_a_request_at_the_spot_the_last_one_left_skips_its_teleport_and_settle(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    submit(root, script="teleport=1,2,3;time=12:00", measure=5)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    s.feed(TRAINER_OK, 32.0)
    s.feed(TRAINER_OK.replace("teleport=1,2,3", "time=12:00"), 32.0)
    for dt, line in QUIET:
        s.feed(line, 30.0 + dt)
    assert s.job.phase == "measure"
    s.feed(pace(), 50.0)
    s.feed(pace(), 55.0)
    assert s.job is None and s.spot == "teleport=1,2,3;time=12:00"
    game.answer()
    r2 = submit(root, script="teleport=1,2,3@1;time=12:00", sets={"VICTORY_A": "1"}, measure=5)
    s.feed(window(), 60.0)
    s.feed(game.answer(), 61.0)
    assert game.seen[-1] == [f"mark request {r2['id']} begin", "set VICTORY_A=1"], "no script line: no teleport"
    assert s.job.phase == "measure", "no trainer wait, no settle"
    s.feed(pace(), 67.0)
    s.feed(pace(), 72.0)
    res2 = result(root, r2["id"])
    assert res2["ok"] and res2["settle"] == "same_spot" and res2["settled"] and res2["same_spot"]
    assert "trainer" not in res2 and "settle=same_spot" in dev_serve.result_fields(res2)
    assert s.spot == "teleport=1,2,3;time=12:00"
    game.answer()
    submit(root, script="teleport=1,2,3;time=12:00", settle="streaming", measure=5)
    s.feed(window(), 90.0)
    s.feed(game.answer(), 91.0)
    assert game.seen[-1][-1] == "script teleport=1,2,3;time=12:00", "an explicit --settle teleports and settles"
    assert "same_spot" not in s.job.result


def test_a_moving_request_forgets_the_spot_and_a_slow_settle_is_recorded(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    r1 = submit(root, script="teleport=1,2,3", snap=False)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    s.feed(TRAINER_OK, 32.0)
    s.feed(DS.format(mbs=500.0), 37.0)
    s.feed(DS.format(mbs=400.0), 32.0 + dev_serve.SETTLE_WAIT_S - 1)
    assert s.job is not None and s.job.phase == "settle"
    s.feed(DS.format(mbs=400.0), 32.0 + dev_serve.SETTLE_WAIT_S + 1)
    res = result(root, r1["id"])
    assert res["settled"] is False and res["settle_timeout_s"] == 45.0
    assert "settle_timeout_s=45" in dev_serve.result_fields(res)
    assert s.spot == "teleport=1,2,3", "a settle timeout still leaves the player there"
    game.answer()
    submit(root, script="teleport=1,2,3;vehicle=adder", snap=False, settle="none")
    s.feed(window(), 100.0)
    s.feed(game.answer(), 101.0)
    s.feed(TRAINER_OK, 102.0)
    s.feed("2026-11-29T13:00:00Z  INFO x: trainer script: vehicle=adder ok at_s=1\n", 103.0)
    assert s.job is None and s.spot is None, "a car: the player may have moved"
    game.answer()
    s.spot, s.same_spot = "teleport=1,2,3", False
    submit(root, script="teleport=1,2,3", snap=False)
    s.feed(window(), 130.0)
    s.feed(game.answer(), 131.0)
    assert game.seen[-1][-1] == "script teleport=1,2,3", "gpud --no-same-spot"


# gpud --status throughput (tools/dev_gpudstat.py) -------------------------------------------------------------------


def test_the_serve_loop_writes_its_states_and_requests_to_the_history(tmp_path):
    import dev_gpudstat
    root = tmp_path / "serve"
    now = [5000.0]
    s = dev_serve.Server(root, float("inf"), tmp_path / "snaps", {"log": "x", "launch": 3}, out=lambda line: None,
                         clock=lambda: now[0])
    s.ready, s.place_check = True, False
    game = Game(root)
    r = submit(root, script="teleport=1,2,3", snap=False)
    now[0] = 5010.0
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    s.feed(TRAINER_OK, 32.0)
    now[0] = 5100.0
    s.feed(DS.format(mbs=400.0), 32.0 + dev_serve.SETTLE_WAIT_S + 1)
    assert s.job is None
    now[0] = 5130.0
    s.feed("", 120.0)
    st = json.loads((root / "status.json").read_text())
    assert st["state"] == "idle" and st["state_since"] == 5130.0
    hist = [json.loads(x) for x in (root / "history.jsonl").read_text().splitlines()]
    assert [(e["kind"], e.get("state")) for e in hist] == [("state", "boot"), ("request", None), ("state", "serving")]
    assert hist[0]["launch"] == 3 and hist[2] == {"kind": "state", "state": "serving", "t0": 5010.0, "t1": 5130.0,
                                                    "launch": 3, "served": 1}
    req = hist[1]
    assert req["id"] == r["id"] and req["ok"] and req["settle_timeout_s"] == 45.0 and req["phases_s"]["settle"] == 46.0
    lines = dev_gpudstat.throughput_lines(root, st, [{"job": "a"}, {"job": "b"}, {"job": "a"}], now=5200.0)
    assert "served 1 (1 ok, 0 failed, 0 abab)" in lines[0] and "settle timeouts 1" in lines[0]
    assert lines[-1] == "queued per job: a 2, b 1"


def test_the_throughput_lines_split_game_and_wall_time_and_count_the_waste(tmp_path):
    import dev_gpudstat
    root = tmp_path / "serve"
    root.mkdir()
    now = 100000.0
    ev = [
        {"kind": "state", "state": "serving", "t0": now - 7200, "t1": now - 3000, "launch": 1, "served": 30},
        {"kind": "state", "state": "waiting for card tests to end", "t0": now - 3000, "t1": now - 2880, "launch": 1},
        {"kind": "state", "state": "switching", "t0": now - 2880, "t1": now - 2800, "launch": 1},
        {"kind": "state", "state": "boot", "t0": now - 2800, "t1": now - 2600, "launch": 2, "served": 0},
        {"kind": "state", "state": "ended", "t0": now - 2600, "t1": now - 2590, "launch": 2, "served": 0},
        {"kind": "state", "state": "yielding to card tests", "t0": now - 2590, "t1": now - 2290, "launch": 2},
        {"kind": "state", "state": "boot", "t0": now - 2290, "t1": now - 2200, "launch": 3, "served": 0},
        {"kind": "request", "t": now - 4000, "id": "old", "ok": True, "phases_s": {"measure": 999}},
        {"kind": "request", "t": now - 1000, "id": "a", "job": "x", "ok": True, "served_s": 100,
         "phases_s": {"send": 1, "trainer": 9, "settle": 30, "measure": 50, "snap": 10}},
        {"kind": "request", "t": now - 500, "id": "b", "job": "x", "ok": True, "served_s": 100, "same_spot": True,
         "phases_s": {"send": 1, "settle": 0, "abab": 88, "snap": 0}, "settle_timeout_s": None},
        {"kind": "request", "t": now - 400, "id": "c", "job": "y", "ok": False, "error": "refused: VICTORY_Q: unknown",
         "requeued": True, "served_s": 12, "phases_s": {"send": 12}},
        {"kind": "request", "t": now - 300, "id": "d", "job": "y", "ok": False, "error": "refused: VICTORY_R: Restart",
         "served_s": 48, "phases_s": {"send": 3, "trainer": 45}, "settle_timeout_s": 45.0},
    ]
    (root / "history.jsonl").write_text("".join(json.dumps(e) + "\n" for e in ev) + "not json\n")
    status = {"state": "serving", "state_since": now - 2200, "launch": 3, "served": 3}
    s = dev_gpudstat.summarize(dev_gpudstat.read_history(root, now - 3600), status, now)
    assert s["served"] == 2 + 1 and s["ok"] == 2 and s["failed"] == 1 and s["requeued"] == 1 and s["abab"] == 1
    assert s["per_h"] == pytest.approx(3.0) and s["covered_s"] == 3600
    assert s["game"] == {"trainer": 71.0, "settle": 30.0, "measure": 148.0}
    assert s["settle_timeouts"] == 1 and s["same_spot"] == 1 and s["refused"] == 2 and s["refused_s"] == 60
    assert s["wall"] == {"serving": 600 + 2200, "drain": 120, "boot": 80 + 200 + 90, "exit": 10, "handover": 300}
    assert (s["launches"], s["empty"], s["empty_s"]) == (3, 1, 210), "launch 2 booted and served nothing"
    lines = dev_gpudstat.throughput_lines(root, status, [], now=now)
    assert lines[0].startswith("throughput (last 60.0 of 60 min): served 3 (2 ok, 1 failed, 1 abab) = 3.0/h; "
                               "game time 4.2 min: measure 59% settle 12% trainer 29% other 0%")
    assert lines[1] == "wall min: serving 46.7 boot 6.2 idle 0.0 exit 0.2 drain 2.0 handover 5.0 lock 0.0 other 0.0"
    assert lines[2] == ("waste: refused 2 (1.0 min, 1 put back), empty launches 1/3 (3.5 min), card-test drain 2.0 "
                        "min, hand-over 5.0 min, lock wait 0.0 min")
    assert lines[3] == "queued per job: none"
    assert dev_gpudstat.throughput_lines(tmp_path, {}, [], now=now)[0].endswith("no history yet "
                                                                                f"({tmp_path / 'history.jsonl'})")


def test_gpud_status_carries_the_throughput_lines_and_write_status_notes_its_states(tmp_path):
    root = tmp_path / "serve"
    root.mkdir()
    dev_gpud.write_status(root, "waiting for the gpu lock", {"launch": 0})
    dev_gpud.write_status(root, "waiting for the gpu lock", {"launch": 0})
    assert not (root / "history.jsonl").exists(), "the same state again: nothing ended"
    dev_gpud.write_status(root, "switching", {"launch": 0})
    hist = [json.loads(x) for x in (root / "history.jsonl").read_text().splitlines()]
    assert [e["state"] for e in hist] == ["waiting for the gpu lock"] and hist[0]["served"] is None
    assert json.loads((root / "status.json").read_text())["state_since"] == pytest.approx(hist[0]["t1"], abs=0.1)
    text = "\n".join(dev_gpud.status_lines(root, worktree(tmp_path / "train")))
    assert "throughput (last" in text and "waste: refused 0" in text and "queued per job: none" in text


def test_a_session_under_the_commit_floor_is_ended_and_its_request_failed_by_name(tmp_path, monkeypatch):
    from test_dev_serve import server as serve_server
    monkeypatch.setenv("ANYXBOXX_COMMIT_FLOOR_GB", "2.5")
    s, printed = serve_server(tmp_path)
    root = tmp_path / "serve"
    free = [8.0]
    mon = dev_gpud.Monitor(s, None, commit_free=lambda: free[0])
    req = submit_at(root, time.time(), sets={"VICTORY_A": "1"}, measure=60, settle="none")
    assert mon.feed(window(), 30.0) is None and s.job is not None
    free[0] = 1.5
    assert mon.feed("", 31.0) is None, "a dip starts the clock"
    free[0] = 9.0
    assert mon.feed("", 35.0) is None and mon.low_since is None, "it came back: the clock resets"
    free[0] = 1.5
    for t in (36.0, 40.0, 45.0):
        assert mon.feed("", t) is None
    assert mon.feed("", 46.0) == "until"
    assert "under the 2.5 GB floor for 10 s" in s.ended["why"]
    r = result(root, req["id"])
    assert not r["ok"] and "the session was ended: free commit 1.5 GB" in r["error"]
    monkeypatch.setenv("ANYXBOXX_COMMIT_FLOOR_GB", "0")
    s2, _ = serve_server(tmp_path / "off")
    mon2 = dev_gpud.Monitor(s2, None, commit_free=lambda: 0.1)
    assert all(mon2.feed("", t) is None for t in (30.0, 60.0, 90.0)), "0 turns the watchdog off"


def test_every_gpud_launch_holds_never_wanted_before_its_first_request(tmp_path, monkeypatch, capsys):
    from test_dev_hold import DONE_ON
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    (root / "base.env").write_text("VICTORY_TRAINER_DIRECT=1\n", encoding="utf-8")
    seen = {}

    def script(n, mon, game):
        if n == 1:
            seen["req"] = submit_at(root, time.time(), script="teleport=-2755.4,-2914.8,12.3", settle="none")
            mon.feed(window(), 30.0)
            game.answer()
            seen["held"] = mon.server.job is None
            mon.feed(DONE_ON, 31.0)
            seen["taken"] = mon.server.job is not None
            seen["sent"] = game.seen[0]
            mon.feed(game.answer(), 32.0)
        (root / "stop").write_text("stop")
        mon.feed("", 40.0)
        return {"boot_s": 28.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    assert rc == 0, capsys.readouterr().out
    assert seen["held"] and seen["taken"] and seen["sent"] == ["script direct=never:on"]


PAD_START = "2026-11-30T15:29:13Z  INFO victory_hle::modules::gameinput::pad_script: pad script: VICTORY_PAD_SCRIPT holds pad inputs (diag) spans=12\n"


def test_a_session_request_served_early_gets_the_whole_launchs_grep_and_scheduled_snaps(tmp_path, monkeypatch, capsys):
    """photomode, 2026-11-30: served at 51 s, its pad presses and photo saves at 60-134 s were only in the launch log
    and no PNG showed them. Now its --grep runs over the whole launch log (session_grep) and --snaps-at PNGs are taken
    on the pad clock between requests, keeping the launch up until the last."""
    sess = {**SESSION, "seconds": 75.0, "snaps_at": [62.0, 70.0]}
    reqs, seen = {}, {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), session=sess, grep="photo save|pad script: down", settle="none")
            serve_some(mon, game, n=1)
            return {"boot_s": 28.0}
        if n == 2:
            group = mon.group
            assert group.seconds == 75.0 and group.schedule.todo == [62.0, 70.0]
            Path(mon.server.facts["log"]).write_text(
                "photo save before the world\n" + window() + 'pad script: down input="MENU" at_s=60.0\n'
                "photo save path=Captures/a.png at_s=80.0\n", encoding="utf-8")
            mon.feed(PAD_START, 10.0)
            mon.feed(window(), 30.0)
            t = 30.0
            while not (root / "results" / reqs["a"]["id"] / "partial.json").exists():
                t += 1
                mon.feed(game.answer(), t)
            reqs["c"] = submit_at(root, time.time(), session=sess, settle="none", measure=10.0)
            mon.feed("", 65.0)
            assert mon.server.job.req["id"] == reqs["c"]["id"]
            mon.feed(game.answer(), 66.0)
            mon.feed(window(), 72.0)
            assert group.schedule.asked is None, "never inside a request"
            mon.feed(game.answer() + window(), 77.0)
            assert mon.server.job is None and group.schedule.asked == (62.0, 77.0)
            mon.feed("", 78.0)
            assert mon.server.pick([]) == [], "no request is taken while the scheduled snap is out"
            assert mon.ended is None, "seconds reached, a scheduled snap still to come: the launch stays up"
            assert game.answer() and game.seen[-1] == ["snap"]
            mon.feed(saved(png(tmp_path / "snaps" / "s1.png")), 79.0)
            mon.feed("", 80.0)
            assert group.schedule.asked == (70.0, 80.0)
            game.answer()
            mon.feed(saved(png(tmp_path / "snaps" / "s2.png")), 81.0)
            seen["before"] = mon.ended
            mon.feed("", 82.0)
            assert mon.ended and mon.ended["why"] == "group served"
            return {"boot_s": 28.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 28.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    assert rc == 0, capsys.readouterr().out
    assert seen["before"] is None
    a = result(root, reqs["a"]["id"])
    assert a["ok"] and a["grep"]["lines"] == 0, "its own window saw none of it"
    sg = a["session_grep"]
    assert sg["lines"] == 2 and sg["from"] == "world" and "at_s=80.0" in sg["first"][1]
    assert "before the world" not in Path(sg["file"]).read_text()
    snaps = a["session_snaps"]
    assert [(s["at_s"], s["took_at_s"]) for s in snaps] == [(62.0, 67.0), (70.0, 70.0)]
    assert all(Path(s["path"]).is_file() and Path(s["path"]).parent.name == reqs["a"]["id"] for s in snaps)
    assert Path(snaps[0]["path"]).name == "session-62s.png"
    c = result(root, reqs["c"]["id"])
    assert "session_grep" not in c and len(c["session_snaps"]) == 2


def test_snaps_at_is_checked_and_raises_the_session_length(tmp_path):
    import dev_session
    dev = load_dev()
    assert dev_session.parse_times("70, 62,62") == [62.0, 70.0]
    for bad in ("6x", "-1", ",".join(["1"] * 1) + "," + ",".join(str(i) for i in range(2, 70))):
        with pytest.raises(ValueError):
            dev_session.parse_times(bad)
    args = types.SimpleNamespace(build=None, save=None, restart=[], until=None, seconds=0.0, snaps_at="62,76")
    sess = dev._ask_session(args)
    assert sess["snaps_at"] == [62.0, 76.0] and sess["seconds"] == 81.0 and sess["build"] == "train"
    args.seconds = 150.0
    assert dev._ask_session(args)["seconds"] == 150.0
    args.snaps_at = None
    assert "snaps_at" not in dev._ask_session(args)
    with pytest.raises(dev_serve.AskError):
        dev_serve.make_request("j", None, {}, 0.0, False, 0.0, 600.0,
                               session={**SESSION, "seconds": 60.0, "snaps_at": [62.0]})
    with pytest.raises(dev_serve.AskError):
        dev_serve.make_request("j", None, {}, 0.0, False, 0.0, 600.0,
                               session={**SESSION, "seconds": 90.0, "snaps_at": [-1.0]})


def test_session_grep_reads_the_log_once_from_world_up(tmp_path):
    import dev_session
    log = tmp_path / "gpud_1.log"
    log.write_text("\x1b[32mphoto\x1b[0m save early\n" + window() + "\x1b[32mphoto\x1b[0m save late\nx\n",
                   encoding="utf-8")
    got = dev_session.session_grep(log, {"a": "photo save", "b": "", "c": "nothing"}, tmp_path / "results")
    assert set(got) == {"a", "c"}
    assert got["a"]["lines"] == 1 and got["a"]["first"] == ["photo save late"]
    assert got["c"]["lines"] == 0 and (tmp_path / "results" / "c" / "session_grep.txt").read_text() == ""
    assert dev_session.session_grep(tmp_path / "gone.log", {"a": "x"}, tmp_path)["a"]["error"].startswith("log not")


# Launch fixed costs: the free-roam check, the boot's streaming, the hold's state ---------------------------------------


def test_free_roam_is_checked_two_seconds_after_the_world_and_a_measure_then_waits_for_streaming(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    s.ready, s.early_s = False, dev_serve.EARLY_S
    game = Game(root)
    assert (dev_serve.READY_S, dev_serve.READY_RETRY_S, dev_serve.EARLY_S) == (2.0, 3.0, 20.0)
    r = submit(root, sets={"VICTORY_A": "1"}, measure=5)
    assert r["settle"] == "none"
    s.feed(window(), 30.0)
    s.feed("", 32.0)
    game.answer()
    s.feed(saved(png(tmp_path / "snaps" / "ready.png")), 33.0)
    assert s.ready and s.job is not None, "taken 3 s after the world, not 11"
    s.feed(game.answer(), 34.0)
    s.feed("", 35.0)
    assert s.job.phase == "settle" and s.job.result["settle"] == "streaming"
    assert "after the world came up" in s.job.result["settle_why"]
    for t, mbs in ((39.0, 90.0), (44.0, 10.0), (49.0, 9.0)):
        s.feed(DS.format(mbs=mbs), t)
    assert s.job.phase == "measure"
    s.feed(pace(), 55.0)
    s.feed(pace(), 60.0)
    assert result(root, r["id"])["settled"]
    game.answer()
    late = submit(root, sets={"VICTORY_A": "1"}, measure=5)
    s.feed(window(), 70.0)
    s.feed(game.answer(), 71.0)
    s.feed("", 72.0)
    assert s.job.req["id"] == late["id"] and s.job.phase == "measure", "40 s after the world: no settle"
    assert dev_serve.measures({"abab": {"name": "X"}}) and not dev_serve.measures({"snap": True})


class _Hold:
    def __init__(self):
        self.go = False

    def ready(self, req, elapsed, send):
        return self.go

    def line(self, line):
        pass

    def facts(self):
        return {}


def test_a_hold_that_settles_is_one_state_not_a_flicker_with_idle(tmp_path):
    root = tmp_path / "serve"
    now = [1000.0]
    s = dev_serve.Server(root, float("inf"), tmp_path / "snaps", {"log": "x", "launch": 1}, out=lambda line: None,
                         clock=lambda: now[0])
    s.ready, s.early_s, s.hold = True, 0.0, _Hold()
    submit(root, sets={"VICTORY_A": "1"}, snap=False)
    s.feed(window(), 30.0)
    for i in range(10):
        now[0] += 0.5
        s.feed("", 31.0 + i / 2)
    assert json.loads((root / "status.json").read_text())["state"] == "holding never wanted"
    s.hold.go = True
    now[0] += 0.5
    s.feed("", 40.0)
    states = [json.loads(x)["state"] for x in (root / "history.jsonl").read_text().splitlines()
              if json.loads(x)["kind"] == "state"]
    assert states == ["boot", "holding never wanted"], states


# Folding Live restart switches into per-request sets (tools/dev_fold.py) ----------------------------------------------


KINDS = {"VICTORY_B": "Live", "VICTORY_C": "Live", "VICTORY_R": "Restart", "VICTORY_S": "Retranslate"}


def _sreq(restart, measure_s=5.0, **session):
    return {"id": "x", "set": {"VICTORY_A": "1"}, "measure_s": measure_s,
            "session": {"build": "train", "save": "house_spawn", "restart": restart, "until": "", "seconds": 0.0,
                        **session}}


def test_fold_moves_live_restart_switches_to_sets_only_for_requests_with_numbers_of_their_own():
    import dev_fold
    both = dev_fold.fold(_sreq({"VICTORY_B": "1", "VICTORY_R": "1"}), KINDS)
    assert both["set"] == {"VICTORY_B": "1", "VICTORY_A": "1"} and both["folded"] == {"VICTORY_B": "1"}
    assert both["session"]["restart"] == {"VICTORY_R": "1"}
    live = dev_fold.fold(_sreq({"VICTORY_B": "0", "VICTORY_C": "2"}), KINDS)
    assert "session" not in live and live["folded_session"]["restart"] == {}, "nothing at boot: a live request"
    other_save = dev_fold.fold(_sreq({"VICTORY_B": "0"}, save="default_checkpoint"), KINDS)
    assert other_save["session"]["restart"] == {} and other_save["session"]["save"] == "default_checkpoint"
    own_build = dev_fold.fold(_sreq({"VICTORY_B": "0"}, build="mine"), KINDS, train=False)
    assert own_build["session"]["build"] == "mine", "its own build still needs its own launch"
    for req, why in ((_sreq({"VICTORY_R": "1", "VICTORY_S": "1"}), None),
                     (_sreq({"VICTORY_B": "1"}, measure_s=0), "numbers, PNG or --grep of its own"),
                     (_sreq({"VICTORY_B": "1"}, seconds=90.0), None),
                     (_sreq({"VICTORY_B": "1"}, until="steady+20"), "timeline"),
                     (_sreq({"VICTORY_B": "1"}, snaps_at=[60.0]), None),
                     (_sreq({"VICTORY_B": "1"}, at_boot=True), "at boot")):
        assert dev_fold.fold(req, KINDS) is None, req
        assert why is None or why in dev_fold.why_not(req)
    snap = {**_sreq({"VICTORY_B": "1"}, measure_s=0), "snap": True}
    assert dev_fold.fold(snap, KINDS)["folded"] == {"VICTORY_B": "1"}, "judged by its own PNG"
    assert dev_fold.fold({**snap, "grep": "x"}, KINDS)["folded"] == {"VICTORY_B": "1"}, "--grep: its own window"
    grep_only = {**_sreq({"VICTORY_B": "1", "VICTORY_R": "1"}, measure_s=0), "grep": "my counter"}
    g = dev_fold.fold(grep_only, KINDS)
    assert g["set"]["VICTORY_B"] == "1" and g["session"]["restart"] == {"VICTORY_R": "1"}, "SPEED: grep folds too"
    abab = _sreq({"VICTORY_B": "1"}, measure_s=0)
    abab["abab"] = {"name": "VICTORY_C"}
    assert dev_fold.fold(abab, KINDS)["folded"] == {"VICTORY_B": "1"}
    back = dev_fold.unfold(live)
    assert back["session"]["restart"] == {"VICTORY_B": "0", "VICTORY_C": "2"} and back["session"]["at_boot"]
    assert back["set"] == {"VICTORY_A": "1"} and "folded" not in back and dev_fold.fold(back, KINDS) is None
    assert dev_fold.refused_not_live({"refused": ["VICTORY_B: VICTORY_B is Restart, not Live"]}, live)
    assert not dev_fold.refused_not_live({"refused": ["VICTORY_A: VICTORY_A is Restart, not Live"]}, live)


def test_fold_kinds_are_read_again_when_the_settings_table_changes(tmp_path):
    import dev_fold
    import dev_warm
    reads = []
    kinds = dev_fold.Kinds(read=lambda tree: reads.append(tree) or {"VICTORY_B": "Live"})
    table = tmp_path / dev_warm.SETTINGS_TABLE
    table.parent.mkdir(parents=True)
    table.write_text("a")
    assert kinds(tmp_path) == {"VICTORY_B": "Live"} and kinds(tmp_path) == {"VICTORY_B": "Live"}
    assert len(reads) == 1
    os.utime(table, (1, 1))
    kinds(tmp_path)
    assert len(reads) == 2


def _table(train: Path) -> None:
    import dev_warm
    table = train / dev_warm.SETTINGS_TABLE
    table.parent.mkdir(parents=True, exist_ok=True)
    table.write_text("".join(f'    Info {{ name: "{k}", group: "G", apply: Apply::{v}, expert: false }},\n'
                             for k, v in KINDS.items()))


def test_gpud_serves_session_arms_of_a_live_switch_in_the_base_session_and_keeps_restart_ones_at_boot(
        tmp_path, monkeypatch, capsys):
    reqs, seen = {}, []

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            _table(tmp_path / "train")
            for name, v in (("off", "0"), ("on", "1")):
                reqs[name] = submit_at(root, time.time(), settle="none", measure=2,
                                       session={**SESSION, "restart": {"VICTORY_B": v}})
            reqs["boot"] = submit_at(root, time.time(), settle="none", measure=2, session=SESSION)
            t = 30.0
            mon.feed(window(), t)
            for _ in range(12):
                t += 1
                mon.feed(game.answer(), t)
                if mon.ended:
                    break
            seen.extend(game.seen)
            return {"boot_s": 20.0}
        if n == 2:
            serve_some(mon, game, n=4)
            return {"boot_s": 20.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 20.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert [x["restart"] for x in launches][:2] == [None, "1"], "both arms in the base launch, R at boot after"
    off, on, boot = (result(root, reqs[k]["id"]) for k in ("off", "on", "boot"))
    assert off["ok"] and on["ok"] and off["folded"] == {"VICTORY_B": "0"} and on["folded"] == {"VICTORY_B": "1"}
    assert "session" not in off and off["log"].endswith("gpud_1.log") and on["log"].endswith("gpud_1.log")
    assert boot["ok"] and boot["log"].endswith("gpud_2.log") and "folded" not in boot
    assert any("set VICTORY_B=0" in x for x in seen) and any("set VICTORY_B=1" in x for x in seen)
    assert "VICTORY_B Live, set per request; served in the base session" in out


def test_a_folded_switch_the_game_refuses_goes_back_at_boot(tmp_path, monkeypatch, capsys):
    reqs = {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            _table(tmp_path / "train")
            reqs["a"] = submit_at(root, time.time(), settle="none", measure=2,
                                  session={**SESSION, "restart": {"VICTORY_B": "1"}})
            game.refuse, game.why = ("set VICTORY_B=1",), "VICTORY_B is Restart, not Live"
            serve_some(mon, game, n=4)
            return {"boot_s": 20.0}
        if n == 2:
            q = json.loads((root / "queue" / f"{reqs['a']['id']}.json").read_text())
            assert q["session"]["restart"] == {"VICTORY_B": "1"} and q["session"]["at_boot"]
            serve_some(mon, game, n=8)
            return {"boot_s": 20.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 20.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert "refused VICTORY_B live; queued again at boot" in out
    r = result(root, reqs["a"]["id"])
    assert r["ok"], r
    assert r["log"].endswith("gpud_2.log") and r["session"]["restart"] == {"VICTORY_B": "1"}


# Group hold: batching on a timeout ---------------------------------------------------------------------------------


def _session_req(root, job, at, restart=None, **kw):
    return submit_at(root, at, job=job, settle="none", measure=2,
                     session={**SESSION, "restart": restart or {"VICTORY_R": "1"}}, **kw)


def test_a_group_waits_for_three_requests_or_its_timeout_while_live_requests_are_served(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_gpud, "GROUP_HOLD_S", 600.0)
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    ledger = dev_gpud.Ledger()
    t0 = 100000.0
    a = _session_req(root, "ja", t0)
    live = submit_at(root, t0 + 1, job="jl", sets={"VICTORY_A": "1"}, measure=2)
    key = dev_gpud.group_key(a, train)
    held = dev_gpud.held_groups(root, train, t0 + 60)
    assert held[key] == {"requests": 1, "jobs": ["ja"], "oldest_s": 60, "left_s": 540}
    assert dev_gpud.choose(root, train, ledger, now=t0 + 60) is None, "the base session serves the live one meanwhile"
    assert not dev_gpud.base_yields(root, train, ledger, now=t0 + 60)
    assert [r["id"] for _, r in dev_gpud.serving(root, train, t0 + 60)] == [live["id"]]
    _session_req(root, "jb", t0 + 120)
    assert dev_gpud.choose(root, train, ledger, now=t0 + 130) is None, "two of two jobs with room: still held"
    _session_req(root, "jc", t0 + 140)
    assert dev_gpud.choose(root, train, ledger, now=t0 + 150) == key, "three: it launches"
    assert dev_gpud.held_groups(root, train, t0 + 150) == {}
    assert dev_gpud.choose(root, train, ledger, now=t0 + 150, hold_s=0) == key


def test_a_held_group_launches_after_its_timeout_when_its_jobs_are_full_or_bumped(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_gpud, "GROUP_HOLD_S", 600.0)
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    ledger = dev_gpud.Ledger()
    t0 = time.time()
    a = _session_req(root, "ja", t0)
    submit_at(root, t0 + 5, job="jl", sets={"VICTORY_A": "1"}, measure=2)  # other work: the hold applies
    key = dev_gpud.group_key(a, train)
    assert dev_gpud.choose(root, train, ledger, now=t0 + 599) is None
    assert dev_gpud.choose(root, train, ledger, now=t0 + 600) == key, "the oldest waited GROUP_HOLD_S"
    other = _session_req(root, "jb", t0 + 1, restart={"VICTORY_R": "2"})
    okey = dev_gpud.group_key(other, train)
    assert okey in dev_gpud.held_groups(root, train, t0 + 10)
    _session_req(root, "jb", t0 + 2, restart={"VICTORY_R": "2"})
    assert okey not in dev_gpud.held_groups(root, train, t0 + 10), "jb has 2 queued: it can add no more"
    third = _session_req(root, "jc", t0 + 3, restart={"VICTORY_R": "3"})
    tkey = dev_gpud.group_key(third, train)
    assert tkey in dev_gpud.held_groups(root, train, t0 + 10)
    assert dev_gpud.bump(root, third["id"])
    assert tkey not in dev_gpud.held_groups(root, train, t0 + 10), "a bumped request skips the hold"
    assert dev_gpud.choose(root, train, ledger, now=t0 + 10) == tkey


def test_gpud_status_names_a_held_group(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_gpud, "GROUP_HOLD_S", 600.0)
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    _session_req(root, "ja", time.time() - 30)
    submit_at(root, time.time(), job="jl", sets={"VICTORY_A": "1"}, measure=2)
    text = "\n".join(dev_gpud.status_lines(root, train))
    assert "held group" in text and "1 request(s) of ja" in text and "launches by 3 requests or in 5" in text


def test_gpud_holds_a_lone_group_request_while_live_work_is_served_then_launches_it_rather_than_idle(
        tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(dev_gpud, "GROUP_HOLD_S", 600.0)
    reqs = []

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs.append(_session_req(root, "ja", time.time()))
            reqs.append(submit_at(root, time.time(), job="jl", sets={"VICTORY_A": "1"}, measure=2))
            serve_some(mon, game, n=12)
            assert mon.ended and mon.ended["why"] == "a session request is next", "no live work left: not idle"
            return {"boot_s": 20.0}
        if n == 2:
            serve_some(mon, game, n=40)
            return {"boot_s": 20.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 20.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert [x["restart"] for x in launches][:2] == [None, "1"]
    live, lone = result(root, reqs[1]["id"]), result(root, reqs[0]["id"])
    assert live["ok"] and live["log"].endswith("gpud_1.log"), "served while the group was held"
    assert lone["ok"] and lone["log"].endswith("gpud_2.log"), "then the held group, well before its 10 min"


# A launch that removed the device: its requests are parked, never launched again -------------------------------------


def test_a_group_launch_that_removes_the_device_parks_its_session_key_and_a_restart_does_not_launch_it(
        tmp_path, monkeypatch, capsys):
    import contextlib
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    monkeypatch.setattr(dev, "acquire_gpu_lock", lambda tag, timeout_s=0.0, clear_tests=True: contextlib.nullcontext())
    train = worktree(tmp_path / "train")
    bad = {**SESSION, "restart": {"VICTORY_R": "0"}}
    a = submit(root, measure=5, session=bad)
    b = submit(root, measure=5, session=bad)
    other = submit(root, measure=5, session={**SESSION, "restart": {"VICTORY_R": "2"}})
    launches = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        launches.append(overrides.get("VICTORY_R"))
        if len(launches) == 1:
            return {"boot_s": 0.0, "died_why": "device_removed"}, 87, 88, 0
        (root / "stop").write_text("stop")
        mon = args.monitor
        mon.server.ready = True
        mon.feed(window(), 30.0)
        return {"boot_s": 20.0}, 88, 88, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    assert dev.main(["gpud", "--train", str(train)]) == 1
    out = capsys.readouterr().out
    assert launches == ["0"], "it died at boot of the VICTORY_R=0 group"
    for r in (a, b):
        res = json.loads((root / "results" / f"{r['id']}.json").read_text())
        assert not res["ok"] and "device removed or driver reset" in res["error"] and "gpud_1.log" in res["error"]
        assert "not launched again" in res["error"] and res["gpu_end"].startswith("driver reset (resets 87 -> 88)")
        assert (root / "parked" / f"{r['id']}.json").exists()
        assert not (root / "queue" / f"{r['id']}.json").exists() and not (root / "queue" / f"{r['id']}.taken").exists()
    assert (root / "queue" / f"{other['id']}.json").exists(), "another session key stays"
    st = json.loads((root / "status.json").read_text())
    assert "parked" in st["stopped"] and a["id"] in st["stopped"]
    assert f"parked {a['id']}, {b['id']}" in out or f"parked {b['id']}, {a['id']}" in out
    (root / "status.json").unlink()  # the stopped daemon's pid is this test's own, still alive
    rc = dev.main(["gpud", "--train", str(train)])
    assert rc == 0, capsys.readouterr().out[-1500:]
    assert launches[1:] and "0" not in launches[1:], "the restart never launches the parked set again"


def test_park_gpu_end_parks_the_request_in_hand_of_a_base_session_only(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    dev_serve.dirs(root)
    hand = submit(root, sets={"VICTORY_A": "1"}, measure=5)
    (root / "queue" / f"{hand['id']}.json").rename(root / "queue" / f"{hand['id']}.taken")
    dev_serve.write_result(root, {"id": hand["id"], "ok": False, "error": "game died: device_removed", "game": ["x"]})
    waiting = submit(root, sets={"VICTORY_A": "2"}, measure=5)
    ids = dev_gpud.park_gpu_end(root, "game died: device_removed", tmp_path / "gpud_3.log", None, hand, train)
    assert ids == [hand["id"]]
    res = json.loads((root / "results" / f"{hand['id']}.json").read_text())
    assert not res["ok"] and res["game"] == ["x"] and "gpud_3.log" in res["error"]
    assert json.loads((root / "parked" / f"{hand['id']}.json").read_text())["id"] == hand["id"]
    assert not (root / "queue" / f"{hand['id']}.taken").exists()
    assert (root / "queue" / f"{waiting['id']}.json").exists()


# picture=dark: a lit sky over flat black geometry (heapcap r10, VICTORY_XMEM_OWN_SEARCH=1) ------------------------


def _frame(path, lower="flat", sky=210):
    import numpy as np
    from PIL import Image
    rng = np.random.default_rng(7)
    h, w = 270, 480
    a = np.full((h, w, 3), sky, np.uint8)
    a[: h // 3] = np.clip(sky + rng.normal(0, 6, (h // 3, w, 1)), 0, 255).astype(np.uint8)
    if lower == "flat":
        a[h // 3:] = (18, 22, 34)
    elif lower == "textured":
        a[h // 3:] = np.clip(30 + rng.normal(0, 12, (h - h // 3, w, 1)), 0, 255).astype(np.uint8)
    else:
        a[h // 3:] = np.clip(120 + rng.normal(0, 25, (h - h // 3, w, 1)), 0, 255).astype(np.uint8)
    Image.fromarray(a).save(path)
    return path


def test_a_lit_sky_over_flat_black_geometry_is_picture_dark_and_textured_shadow_is_not(tmp_path):
    flat = dev_serve.picture_facts(_frame(tmp_path / "flat.png"))
    assert flat["picture"] == "dark" and flat["dark_share"] == 1.0 and flat["sky"] >= 200
    assert dev_serve.picture(_frame(tmp_path / "shadow.png", "textured")) == "clear", "real shadow keeps texture"
    assert dev_serve.picture(_frame(tmp_path / "dusk.png", "flat", sky=60)) == "clear", "a dark sky: night, a room"
    assert dev_serve.picture(_frame(tmp_path / "day.png", "lit")) == "clear"


HEAPCAP = Path("E:/Gta6/AnyXboxX-coord/serve/results")
BROKEN = HEAPCAP / "20261130T183409796-heapcap" / "snap-0076s-f7086.png"
GOOD = HEAPCAP / "20261130T190535196-heapcap" / "snap-0041s-f4000.png"


@pytest.mark.skipif(not (BROKEN.is_file() and GOOD.is_file()), reason="heapcap r10's PNGs are on the game PC only")
def test_the_real_black_world_png_is_dark_and_a_good_one_is_clear():
    broken = dev_serve.picture_facts(BROKEN)
    assert broken["picture"] == "dark" and broken["dark_share"] > 0.35, broken
    good = dev_serve.picture_facts(GOOD)
    assert good["picture"] == "clear" and good["dark_share"] < 0.1, good


def test_an_abab_side_far_darker_than_the_other_is_called_dark():
    import dev_abab
    flip = dev_abab.Flip(dev_abab.parse_spec("VICTORY_A=0,1"))
    for i, share in enumerate((0.05, 0.4, 0.06, 0.42)):
        seg = flip.start(10.0 * i, i)
        seg.picture, seg.dark_share = "clear", share
    assert dev_abab.dark_side(flip, dev_serve.DARK_JUMP) == "B"
    assert [s.picture for s in flip.segments] == ["clear", "dark", "clear", "dark"]
    assert [s["dark_share"] for s in flip.result()["segments"]] == [0.05, 0.4, 0.06, 0.42]
    same = dev_abab.Flip(dev_abab.parse_spec("VICTORY_A=0,1"))
    for i, share in enumerate((0.3, 0.35, 0.3, 0.33)):
        seg = same.start(10.0 * i, i)
        seg.picture, seg.dark_share = "clear", share
    assert dev_abab.dark_side(same, dev_serve.DARK_JUMP) is None


def test_a_dark_snap_is_noted_in_the_result(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    r = submit(root, sets={"VICTORY_A": "1"}, snap=True)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    s.feed("", 32.0)
    game.answer()
    (tmp_path / "snaps").mkdir(exist_ok=True)
    s.feed(saved(_frame(tmp_path / "snaps" / "snap-1.png")), 33.0)
    res = result(root, r["id"])
    assert res["picture"] == "dark" and res["dark_share"] == 1.0
    assert any("picture=dark" in n for n in res["notes"])


# Aging: nothing waits much past an hour ------------------------------------------------------------------------


def test_an_aged_request_goes_ahead_of_newer_fps_requests_and_skips_the_hold(tmp_path, monkeypatch):
    monkeypatch.setattr(dev_gpud, "AGE_S", 2400.0)
    monkeypatch.setattr(dev_gpud, "GROUP_HOLD_S", 600.0)
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    ledger = dev_gpud.Ledger()
    t0 = 200000.0
    old = _session_req(root, "glassfix", t0, priority="diag")
    for i in range(3):
        submit_at(root, t0 + 600 + i, job=f"j{i}", sets={"VICTORY_A": "1"}, measure=2, priority="fps")
    key = dev_gpud.group_key(old, train)
    assert dev_gpud.choose(root, train, ledger, now=t0 + 700) is None, "fps live requests first while young"
    assert key in dev_gpud.held_groups(root, train, t0 + 500)
    at = t0 + dev_gpud.AGE_S
    assert dev_gpud.load_queue(root, at)[0][1]["id"] == old["id"], "aged: first in serving order"
    assert dev_gpud.held_groups(root, train, at) == {}
    assert dev_gpud.choose(root, train, ledger, now=at) == key, "it beats the live rules, as a bump does"
    assert dev_gpud.base_yields(root, train, ledger, now=at)
    live = _queue_live_only(tmp_path / "live")
    assert [r["id"] for _, r in dev_gpud.load_queue(live, 300000.0)][0].endswith("old"), "aged live first too"


def _queue_live_only(root):
    dev_serve.dirs(root)
    for i, (at, prio) in enumerate(((300000.0 - 2500, "diag"), (300000.0 - 10, "fps"))):
        req = dev_serve.make_request("old" if i == 0 else "new", None, {"VICTORY_A": "1"}, 0.0, False, 2.0, 600.0,
                                     now=at, priority=prio)
        dev_serve.queue_request(root, req)
    return root


def test_gpud_status_shows_the_oldest_wait(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    submit_at(root, time.time() - 1500, sets={"VICTORY_A": "1"}, measure=2)
    text = "\n".join(dev_gpud.status_lines(root, train))
    assert "queue: 1, oldest waited 25 min (aged past" in text


def test_recover_keeps_the_answer_of_a_group_request_already_served(tmp_path):
    root = tmp_path / "serve"
    dev_serve.dirs(root)
    served, hand = submit(root, measure=5), submit(root, measure=5)
    for r in (served, hand):
        os.replace(root / "queue" / f"{r['id']}.json", root / "queue" / f"{r['id']}.taken")
    (root / "results" / served["id"]).mkdir()
    (root / "results" / served["id"] / "partial.json").write_text(json.dumps(
        {"id": served["id"], "ok": True, "error": None, "measure": {"fps": 31}}), encoding="utf-8")
    assert sorted(dev_gpud.recover(root)) == sorted([served["id"], hand["id"]])
    s = json.loads((root / "results" / f"{served['id']}.json").read_text())
    assert s["ok"] and s["measure"]["fps"] == 31 and "no launch numbers" in s["notes"][-1]
    h = json.loads((root / "results" / f"{hand['id']}.json").read_text())
    assert not h["ok"] and "gpud stopped while serving it" in h["error"]


def test_gpud_measure_max_s_caps_a_long_measure_and_says_so(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    s.measure_max_s = 30.0
    game = Game(root)
    r = submit(root, sets={"VICTORY_A": "1"}, measure=90)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    for t in range(36, 70, 5):
        s.feed(pace(), float(t))
    res = result(root, r["id"])
    assert res["ok"] and res["measure_capped"] == {"asked_s": 90.0, "measured_s": 30.0}
    assert res["phases_s"]["measure"] <= 35
    short = submit(root, sets={"VICTORY_A": "1"}, measure=20)
    game.answer()
    s.feed(window(), 80.0)
    s.feed(game.answer(), 81.0)
    for t in range(86, 110, 5):
        s.feed(pace(), float(t))
    assert "measure_capped" not in result(root, short["id"])


def test_a_new_gpud_starts_beside_a_stopped_or_exited_one_and_waits_for_a_stopping_one(tmp_path):
    root = tmp_path / "serve"
    root.mkdir()

    def status(state, pid=4242):
        (root / "status.json").write_text(json.dumps({"pid": pid, "state": state, "updated": time.time()}))

    status("stopped")
    assert dev_gpud.start_blocker(root, running=lambda pid: True) is None, "status says stopped"
    status("serving")
    assert dev_gpud.start_blocker(root, running=lambda pid: False) is None, "its pid has exited"
    assert dev_gpud.start_blocker(root, running=lambda pid: True)["pid"] == 4242, "a live gpud blocks"
    (root / "stop").write_text("")
    t = [0.0]
    alive = {"n": 3}

    def running(pid):
        alive["n"] -= 1
        return alive["n"] > 0

    said = []
    assert dev_gpud.start_blocker(root, said.append, clock=lambda: t[0],
                                  sleep=lambda s: t.__setitem__(0, t[0] + s), running=running) is None
    assert t[0] == 2.0 and "waiting up to 60 s" in said[0], "a stopping gpud is waited for"
    assert dev_gpud.start_blocker(root, said.append, wait_s=5, clock=lambda: t[0],
                                  sleep=lambda s: t.__setitem__(0, t[0] + s), running=lambda pid: True)["pid"] == 4242
    assert not dev_gpud.pid_running(2 ** 30) and dev_gpud.pid_running(os.getpid())


# `ask --pair` (tools/dev_pair.py) ------------------------------------------------------------------------------------


def test_a_pair_is_a_warm_up_and_abba_launches_that_never_share_a_launch(tmp_path):
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    spec = dev_pair.parse_spec("VICTORY_S=0,1", 4)
    assert dev_pair.order(4) == ["W", "A", "B", "B", "A"] and dev_pair.order(2) == ["W", "A", "B"]
    for text, n, why in (("VICTORY_S=0,1", 3, "even"), ("VICTORY_S=0,1", 10, "even"), ("VICTORY_S=1", 4, "two")):
        with pytest.raises(dev_pair.PairError, match=why):
            dev_pair.parse_spec(text, n)
    sess = {"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "", "seconds": 0.0}
    base = dev_serve.make_request("j", "teleport=1,2,3", {}, 0.0, True, 30.0, 600.0, now=5000.0, session=sess)
    with pytest.raises(dev_pair.PairError, match="--measure"):
        dev_pair.requests({**base, "measure_s": 0}, spec)
    reqs = dev_pair.requests(base, spec)
    assert [(r["pair"]["arm"], r["session"]["restart"]["VICTORY_S"]) for r in reqs] == [
        ("W", "1"), ("A", "0"), ("B", "1"), ("B", "1"), ("A", "0")]
    assert all(r["session"]["restart"]["VICTORY_R"] == "1" for r in reqs) and reqs[2]["id"] == base["id"] + "-p2"
    for r in reqs:
        dev_serve.queue_request(root, r)
    plain = submit(root, session={**sess, "restart": {"VICTORY_R": "1", "VICTORY_S": "0"}}, measure=5)
    keys = [dev_gpud.group_key(r, train) for r in reqs]
    assert len(set(keys)) == 5 and dev_gpud.group_key(plain, train) not in keys
    assert dev_gpud.pick_group(root, keys[1], train) == [root / "queue" / f"{reqs[1]['id']}.json"], \
        "the A launch takes neither the other A launch nor a plain request of the same value"
    assert dev_gpud.hold_of(root, [reqs[1]], time.time(), 600.0) is None, "a pair launch is never held for joiners"
    assert [r["id"] for _, r in dev_gpud.load_queue(root) if r.get("pair")] == [r["id"] for r in reqs], "in order"
    assert "j already has 2 queued" in dev_serve.queue_full(root, "j"), "the pair counts once, the plain one once"


def _answer(fps, age=600.0):
    return {"ok": True, "measure": {"windows": 6, "fps": fps}, "launch_age_s": age}


def test_a_pair_is_judged_b_against_the_a_launches_around_it(tmp_path):
    manifest = {"id": "p", "name": "VICTORY_S", "values": ["0", "1"],
                "launches": [{"id": f"r{i}", "arm": a} for i, a in enumerate(dev_pair.order(4))]}
    results = {"r0": _answer(20.0), "r1": _answer(30.0), "r2": _answer(33.0), "r3": _answer(33.6), "r4": _answer(30.4)}
    j = dev_pair.judge(manifest, results)
    v = j["verdict"]
    assert v["verdict"] == "KEEP" and v["n"] == 2 and 9 < v["mean_pct"] < 11 and not j["pending"]
    assert v["ci95_pct"][0] < v["mean_pct"] < v["ci95_pct"][1]
    assert "verdict: KEEP" in dev_pair.lines(j)[-1] and "launch_age_s=600.0" in dev_pair.lines(j)[1]
    pending = dev_pair.judge(manifest, {**results, "r3": None})
    assert pending["verdict"]["verdict"] == "INVALID" and pending["pending"] == ["r3"]
    failed = dev_pair.judge(manifest, {**results, "r2": {"ok": False}})
    assert failed["verdict"]["verdict"] == "INVALID", "one B launch left: not judged"


def test_ask_pair_queues_the_launches_and_pair_result_judges_them(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    assert dev.main(["ask", "--pair", "VICTORY_S=0,1", "--measure", "30", "--teleport=1,2,3", "--submit"]) == 0
    pid = capsys.readouterr().out.strip().splitlines()[-1]
    queued = sorted(p.stem for p in (root / "queue").glob("*.json"))
    assert queued == sorted([pid] + [f"{pid}-p{i}" for i in range(1, 5)])
    manifest = dev_pair.read_manifest(root, pid)
    assert [x["arm"] for x in manifest["launches"]] == ["W", "A", "B", "B", "A"]
    assert dev.main(["ask", "--pair-result", pid]) == 2
    assert "PENDING" in capsys.readouterr().out
    for x, fps in zip(manifest["launches"], (20.0, 30.0, 33.0, 33.6, 30.4)):
        dev_serve.write_result(root, {"id": x["id"], **_answer(fps)})
    assert dev.main(["ask", "--pair-result", pid]) == 0
    out = capsys.readouterr().out
    assert f"DEV ask PASS pair={pid} VICTORY_S verdict=KEEP paired=+" in out
    assert dev.main(["ask", "--pair", "VICTORY_S=0,1", "--submit"]) == 1
    assert "--measure" in capsys.readouterr().out
    monkeypatch.setattr(dev.dev_serve, "server_alive", lambda root: {"pid": 7, "daemon": "gpud", "features": ["abab"]})
    assert dev.main(["ask", "--pair", "VICTORY_S=0,1", "--measure", "30", "--submit", "--save", "x"]) == 1
    assert "predates --pair" in capsys.readouterr().out


# The game's real `snap saved` line: ANSI colour codes around `path=` (2026-11-30: none was matched).
def ansi_saved(path):
    return (f"\x1b[2m2026-11-30T21:24:17.184166Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mvictory_gpu::snap\x1b[0m"
            f"\x1b[2m:\x1b[0m snap saved \x1b[3mpath\x1b[0m\x1b[2m=\x1b[0m{path} \x1b[3mframe\x1b[0m\x1b[2m=\x1b[0m5003\n")


def test_scheduled_snaps_match_the_games_coloured_line_even_split_across_reads(tmp_path):
    import dev_session
    game_dir = tmp_path / "gpud_snaps"
    shot = png(game_dir / "snap-0062s-f5003.png")
    server = types.SimpleNamespace(ready=True, job=None, exiting_at=None, ended=None, fatal=None, seq=0,
                                   sent=[], said=[])
    server._send = server.sent.append
    server.out = server.said.append
    s = dev_session.Schedule([62.0, 64.0])
    s.feed(PAD_START, 10.0, server)
    s.feed("", 71.0, server)
    assert server.sent == [], "pad clock 61 s"
    server.job = object()
    s.feed("", 72.0, server)
    assert server.sent == [], "a request in hand: never inside one"
    server.job = None
    s.feed("", 100.0, server)
    assert server.sent == [["snap"]] and s.asked == (62.0, 100.0)
    line = ansi_saved(shot)
    s.feed(line[:90], 100.5, server)
    s.feed(line[90:], 101.0, server)
    assert s.taken[62.0]["path"] == str(shot), "the coloured line, split over two reads, is matched"
    assert s.taken[62.0]["late_s"] == 28.0, "sent 28 s after its time (a request was in hand): it says so"
    assert s.asked == (64.0, 101.0), "the next goes at once, not 30 s later"
    s.feed(ansi_saved(png(game_dir / "snap-0064s-f5010.png")), 102.0, server)
    assert not s.pending and s.taken[64.0]["path"].endswith("snap-0064s-f5010.png")
    got = s.answer({"session": {"snaps_at": [62.0, 64.0]}}, tmp_path / "results" / "r")
    assert [Path(g["path"]).name for g in got] == ["session-62s.png", "session-64s.png"]
    assert all(Path(g["path"]).is_file() for g in got)


def test_a_session_with_timed_snaps_gets_the_launchs_snaps_copied_before_the_next_launch_empties_them(tmp_path):
    import dev_session
    root = tmp_path / "serve"
    game_dir = tmp_path / "dev" / "gpud_snaps"
    shots = [png(game_dir / f"snap-00{s}s-f{s}0.png") for s in (20, 30, 40)]
    log = tmp_path / "gpud_3.log"
    log.write_text("".join(ansi_saved(p) for p in shots) + ansi_saved(game_dir / "gone.png"), encoding="utf-8")
    req = {"id": "t-job", "session": {**SESSION, "restart": {"VICTORY_SNAP_EVERY_S": "10"}}}
    assert dev_session.timed_every(req) == 10.0
    assert dev_session.timed_every({"session": {"restart": {"VICTORY_SNAP_EVERY_S": "86400"}}}) == 0.0
    group = dev_gpud.Group(root, ("b", "s", ()))
    group.waiting["t-job"] = {"result": {"id": "t-job", "ok": True}, "req": req}
    group.finish({"log": str(log), "ended": "group served"}, at_s=50.0)
    r = result(root, "t-job")
    t = r["session_timed_snaps"]
    assert r["ok"] and t["count"] == 3 and t["every_s"] == 10.0 and t["first"][0] == "snap-0020s-f200.png"
    assert sorted(p.name for p in (root / "results" / "t-job" / "timed").iterdir()) == [p.name for p in shots]
    for p in shots:
        p.unlink()
    assert (root / "results" / "t-job" / "timed" / shots[0].name).is_file(), "the copies outlive the game's folder"


def test_a_stop_lets_the_served_requests_session_script_end_and_fails_one_it_cuts(tmp_path, monkeypatch, capsys):
    """modux, 2026-11-30: a stop at 38 s cut a --seconds 240 session (its VICTORY_MENU_V2_DRIVE ran to 218 s) and
    the request was answered ok."""
    monkeypatch.setattr(dev_gpud, "STOP_GRACE_S", 100.0)
    sess = {**SESSION, "seconds": 120.0}
    reqs, seen = {}, {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), session=sess, settle="none")
            serve_some(mon, game, n=1)
            return {"boot_s": 28.0}
        if n == 2:
            serve_some(mon, game, n=3)
            assert (root / "results" / reqs["a"]["id"] / "partial.json").exists()
            reqs["late"] = submit_at(root, time.time(), session=sess, settle="none")
            (root / "stop").write_text("stop")
            mon.feed("", 38.0)
            seen["at_38"] = mon.ended
            seen["taken"] = mon.server.job
            mon.feed("", 121.0)
            seen["at_121"] = mon.ended
            return {"boot_s": 28.0}
        return {"boot_s": 28.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert seen["at_38"] is None and seen["taken"] is None, "the stop takes no new request and cuts nothing yet"
    assert "letting" in out and seen["at_121"]["why"] == "stop requested"
    assert result(root, reqs["a"]["id"])["ok"], "its 120 s ran out before the launch ended"
    assert not (root / "results" / f"{reqs['late']['id']}.json").exists(), "the later one waits in the queue"


def test_a_session_cut_before_its_script_ended_is_answered_failed(tmp_path):
    root = tmp_path / "serve"
    req = {"id": "m-modux", "session": {**SESSION, "seconds": 240.0, "snaps_at": [200.0]}}
    group = dev_gpud.Group(root, ("b", "s", ()))
    group.waiting["m-modux"] = {"result": {"id": "m-modux", "ok": True}, "req": req}
    assert group.owed(38.0) == ["m-modux"]
    group.finish({"ended": "stop requested; 1 request(s) cut after 300 s"}, at_s=38.0)
    r = result(root, "m-modux")
    assert not r["ok"] and "before its script ended: its --seconds 240 not reached" in r["error"]
    assert "1 of its --snaps-at not taken (200 s)" in r["error"]
    group.waiting["m-modux"] = {"result": {"id": "m-modux", "ok": True}, "req": {**req, "session": SESSION}}
    group.finish({"ended": "group served"}, at_s=38.0)
    assert result(root, "m-modux")["ok"]


def test_builds_wait_while_gpud_waits_for_ram_to_launch_even_with_builds_free(tmp_path, monkeypatch):
    import dev_throttle
    locks = tmp_path / "locks"
    assert dev_throttle.gpud_wants_ram(locks) is None
    dev_throttle.want_ram(locks, 12.0, 4.2, 3)
    assert dev_throttle.gpud_wants_ram(locks)["queued"] == 3
    assert dev_throttle.gpud_wants_ram(locks, now=time.time() + 31) is None, "a stale marker is a gpud gone"
    said, t = [], [0.0]
    left = iter([{"need_gb": 12.0, "free_gb": 4.2, "queued": 3}] * 3 + [None])
    waited = dev_throttle.wait_for_gpud_ram(locks, "build", said.append, sleep=lambda s: t.__setitem__(0, t[0] + s),
                                            clock=lambda: t[0], wants=lambda: next(left))
    assert waited == 6.0 and "the game goes first" in said[0] and "going on after waiting 6s" in said[-1]
    said.clear()
    waited = dev_throttle.wait_for_gpud_ram(locks, "build", said.append, sleep=lambda s: t.__setitem__(0, t[0] + s),
                                            clock=lambda: t[0], max_s=10.0)
    assert waited >= 10.0 and "over 10 s" in said[-1], "RAM held by something else: builds go on after max_s"
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", locks)
    monkeypatch.setattr(dev, "builds_free", lambda: True)
    monkeypatch.setattr(dev_throttle, "WANT_RAM_POLL_S", 0.01)
    dev_throttle.want_ram(locks, 12.0, 4.2, 3)
    took = []

    def launch_soon():
        time.sleep(0.2)
        dev_throttle.clear_want_ram(locks)
    import threading
    th = threading.Thread(target=launch_soon)
    th.start()
    began = time.monotonic()
    with dev.build_slot("build")():
        took.append(time.monotonic() - began)
    th.join()
    assert took[0] >= 0.15, "the slot was taken only after gpud launched"


def test_ask_measures_only_when_asked_and_no_measure_wins(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)

    def asked(*argv):
        assert dev.main(["ask", "--teleport=1,2,3", "--submit", *argv]) == 0
        rid = capsys.readouterr().out.strip().splitlines()[-1]
        q = root / "queue" / f"{rid}.json"
        measure = json.loads(q.read_text())["measure_s"]
        q.unlink()
        return measure

    assert asked() == 0.0, "a visual request has no measure phase unless it asks"
    assert asked("--priority", "diag") == 0.0
    assert asked("--measure", "20") == 20.0
    assert asked("--measure", "20", "--no-measure", "--priority", "diag") == 0.0


def test_a_group_whose_game_dies_before_the_world_gets_one_retry_then_a_clear_failure(tmp_path, monkeypatch, capsys):
    """lowmem, 2026-11-30 (gpud_6.log): a launch died exit_1 at 2.5 s, before the world."""
    reqs = {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), session=SESSION, settle="none")
            serve_some(mon, game)
            return {"boot_s": 28.0}
        if n in (2, 3):
            mon.feed("booting\n", 2.5)
            return {"boot_s": 0.0, "died_s": 2.5, "died_why": "exit_1"}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 26.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert [x["restart"] for x in launches] == [None, "1", "1", None], "one retry, then not launched again"
    a = result(root, reqs["a"]["id"])
    assert not a["ok"] and "died before the world in 2 launches with restart {'VICTORY_R': '1'}" in a["error"]
    assert "exit_1" in a["error"] and "gpud_2.log" in a["error"] and "gpud_3.log" in a["error"]
    assert "its group gets one more launch" in out and "its group is failed, not launched again" in out
    ledger = dev_gpud.Ledger()
    key = ("b", "s", (("VICTORY_R", "1"),))
    ledger.died_at_boot(key, "exit_1", "l1")
    assert ledger.boot_dead(key) is None
    ledger.died_at_boot(key, "exit_1", "l2")
    assert "l1" in ledger.boot_dead(key) and not ledger.dead(key, "other-snapshot"), "whatever the build snapshot"


def test_the_six_hour_status_splits_the_wall_and_counts_served_per_hour(tmp_path):
    import dev_gpudstat
    root = tmp_path / "serve"
    root.mkdir()
    now = 100000.0
    h = 3600.0
    ev = [
        {"kind": "state", "state": "boot", "t0": now - 7 * h, "t1": now - 6 * h + 60, "launch": 1},
        {"kind": "state", "state": "settling", "t0": now - 6 * h + 60, "t1": now - 6 * h + 120, "launch": 1},
        {"kind": "state", "state": "serving", "t0": now - 6 * h + 120, "t1": now - 3 * h, "launch": 1},
        {"kind": "state", "state": "idle", "t0": now - 3 * h, "t1": now - 3 * h + 600, "launch": 1},
        {"kind": "state", "state": "exiting", "t0": now - 3 * h + 600, "t1": now - 3 * h + 630, "launch": 1},
        {"kind": "state", "state": "waiting for free RAM", "t0": now - 3 * h + 630, "t1": now - 2 * h, "launch": 2},
        {"kind": "held", "t": now - 3 * h + 100, "s": 10.0},
        {"kind": "held", "t": now - 3 * h + 110, "s": 10.0},
        {"kind": "held", "t": now - 7 * h, "s": 10.0},
    ] + [{"kind": "request", "t": now - 6 * h + 200 + i * 900, "served_s": 30.0} for i in range(4)] + [
        {"kind": "request", "t": now - 100, "served_s": 60.0},
        {"kind": "request", "t": now - 50, "requeued": True, "served_s": 5.0}]
    (root / "history.jsonl").write_text("".join(json.dumps(e) + "\n" for e in ev))
    status = {"state": "holding never wanted", "state_since": now - 2 * h, "launch": 3, "served": 0}
    s = dev_gpudstat.six_hours(dev_gpudstat.read_history(root, now - 6 * h), status, now)
    w = s["wall"]
    assert w["boot"] == 60 and w["serving"] == 3 * h - 120 and w["exit"] == 30 and w["ram_refused"] == h - 630
    assert w["held"] == 20 and w["idle"] == 580, "held samples come out of idle"
    assert w["settle"] == 60 + 2 * h, "settling and the never wanted hold"
    assert s["per_h"] == [4, 0, 0, 0, 0, 1] and s["served"] == 5 and s["game_s"] == 180
    lines = dev_gpudstat.six_hour_lines(root, status, now=now)
    assert lines[0] == ("last 6 h wall min (of 360.0): serving 178.0 timeline 0.0 boot 1.0 settle 121.0 exit 0.5 "
                        "idle 9.7 held 0.3 ram_refused 49.5 card_tests 0.0 down 0.0 other 0.0")
    assert lines[1] == "last 6 h idle split min: unlabelled 9.7"
    assert lines[2] == "last 6 h served per hour, oldest first: 4 0 0 0 0 1 (5 served, 3.0 min inside requests)"


def test_idle_is_split_by_its_cause_and_gaps_count_as_down(tmp_path):
    import dev_gpudstat
    now = 50000.0
    ev = [{"kind": "state", "state": s, "t0": now - t0, "t1": now - t1, "launch": 1} for s, t0, t1 in (
        ("idle: queue empty", 3600, 3000), ("idle: timeline", 3000, 2400), ("idle: held group", 2400, 2340),
        ("idle: deferred (build lacks their settings)", 2340, 2280), ("serving", 2280, 1200), ("idle", 600, 0))]
    s = dev_gpudstat.six_hours(ev, {}, now, window_s=3600.0)
    w = s["wall"]
    assert w["idle"] == 1260 and w["timeline"] == 600 and w["held"] == 60 and w["down"] == 600, "1200-600 s: no state"
    assert s["idle"] == {"queue empty": 600, "deferred (build lacks their settings)": 60, "unlabelled": 600}
    assert dev_gpudstat.summarize(ev, {}, now)["wall"]["idle"] == 1920, "the 1 h view still counts every idle"
    root = tmp_path / "serve"
    train = worktree(tmp_path / "train")
    facts = {}
    assert dev_gpud.base_idle_cause(root, train, 0.0, facts) == "idle: queue empty"
    r = submit(root, sets={"VICTORY_A": "1"})
    p = root / "queue" / f"{r['id']}.json"
    p.write_text(json.dumps({**json.loads(p.read_text()), "deferred": {"why": "x"}}))
    assert dev_gpud.base_idle_cause(root, train, 0.0, facts) == "idle: deferred (build lacks their settings)"
    assert dev_gpud.base_idle_cause(root, train, 0.0, {"tests_waiting": [1]}) == "idle: card tests waiting"
    group = dev_gpud.Group(root, ("b", "s", ()), seconds=100.0)
    assert dev_gpud.group_idle_cause(root, group, 50.0) == "idle: timeline"
    assert dev_gpud.group_idle_cause(root, group, 120.0) == "idle: group done"
    from test_dev_serve import server as serve_server
    sv, _ = serve_server(tmp_path / "sv")
    sv.idle_label = lambda el: "idle: queue empty"
    sv.world_at = 1.0
    sv.feed("", 40.0)
    assert json.loads((tmp_path / "sv" / "serve" / "status.json").read_text())["state"] == "idle: queue empty"


def test_grep_requests_differing_in_a_live_switch_share_one_launch_each_with_its_own_value(tmp_path, monkeypatch,
                                                                                            capsys):
    """SPEED (2026-11-30 22:10): --grep requests folded too; R stays at boot, B goes per request."""
    reqs, seen = {}, []

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            _table(tmp_path / "train")
            for name, v in (("off", "0"), ("on", "1")):
                reqs[name] = submit_at(root, time.time(), settle="none", snap=False, grep="my counter",
                                       session={**SESSION, "restart": {"VICTORY_R": "1", "VICTORY_B": v}})
            serve_some(mon, game, n=2)
            return {"boot_s": 20.0}
        if n == 2:
            Path(mon.server.facts["log"]).write_text(window() + "my counter 7\n", encoding="utf-8")
            serve_some(mon, game, n=10)
            seen.extend(game.seen)
            return {"boot_s": 20.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 20.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert [x["restart"] for x in launches][:3] == [None, "1", None], "one launch for both arms"
    off, on = (result(root, reqs[k]["id"]) for k in ("off", "on"))
    assert off["ok"] and on["ok"] and off["folded"] == {"VICTORY_B": "0"} and on["folded"] == {"VICTORY_B": "1"}
    assert off["log"] == on["log"] and off["session"]["restart"] == {"VICTORY_R": "1"}
    assert "session_grep" not in off, "a whole-launch grep would mix the arms"
    assert any("set VICTORY_B=0" in x for x in seen) and any("set VICTORY_B=1" in x for x in seen)


def test_an_exiting_game_is_killed_once_its_exit_library_save_is_logged_unless_a_clean_exit_was_asked(tmp_path):
    from test_dev_serve import server as serve_server
    saved = "2026-11-30T22:18:56Z  INFO victory_gpu::pipeline::library: host pipeline library saved bytes=1\n"
    s, _ = serve_server(tmp_path)
    mon = dev_gpud.Monitor(s, None, commit_free=lambda: None)
    s.exiting_at, s.ended = 100.0, {"how": "until", "why": "group served", "at_s": 100.0}
    assert mon.feed("teardown line\n", 101.0) is None
    assert mon.feed(saved, 101.5) == "exit: killed" and s.ended["killed_after_s"] == 1.5
    s2, _ = serve_server(tmp_path / "b")
    mon2 = dev_gpud.Monitor(s2, None, commit_free=lambda: None)
    s2.exiting_at, s2.ended = 10.0, {"how": "until", "why": "x", "at_s": 10.0}
    assert mon2.feed("", 13.9) is None and mon2.feed("", 14.0) == "exit: killed", "no save line: EXIT_KILL_S"
    group = dev_gpud.Group(tmp_path / "serve", ("b", "s", ()))
    group.defer({"id": "c"}, {"id": "c", "session": {**SESSION, "clean_exit": True}})
    s3, _ = serve_server(tmp_path / "c")
    mon3 = dev_gpud.Monitor(s3, group, commit_free=lambda: None)
    s3.exiting_at, s3.ended = 10.0, {"how": "until", "why": "x", "at_s": 10.0}
    assert mon3.feed(saved, 20.0) is None, "--clean-exit: the game's own exit"
    import dev_fold
    assert dev_fold.why_not({"session": {"restart": {"VICTORY_B": "1"}, "clean_exit": True}}) == "asks a clean exit"
    dev = load_dev()
    args = types.SimpleNamespace(build=None, save=None, restart=[], until=None, seconds=0.0, snaps_at=None, pair=None,
                                 clean_exit=True)
    assert dev._ask_session(args)["clean_exit"] is True


def test_abab_with_a_warm_up_labels_each_segment_by_the_value_the_games_mark_line_says_it_ran(tmp_path):
    """heappass 20261130T210547491: with the warm-up, the Server sent values by raw position (segment 2 ran B but
    was labelled A): every side, B-A and the verdict came out inverted."""
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    r = abab_req(root, segments=4, snap=False, settle="none")
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    assert s.job.phase == "abab" and s.job.flip.spec["warmup"]
    value = {"VICTORY_A": "0"}
    t = 31.0
    while s.job is not None:
        log = game.answer()
        for lines in game.seen:
            for x in lines:
                if x.startswith("set VICTORY_A="):
                    value["VICTORY_A"] = x.split("=", 1)[1]
        s.feed(log, t + 1)
        fps = 30.0 if value["VICTORY_A"] == "0" else 40.0
        s.feed(pace(fps=fps), t + 6)
        s.feed(pace(fps=fps), t + 9)
        s.feed("", t + 16)
        t += 16
    marks = [x[0].rsplit("=", 1)[1] for x in game.seen if x and x[0].startswith(f"mark request {r['id']} segment")]
    assert marks == ["0", "0", "1", "0", "1"], "warm-up A, then A B A B as sent"
    ab = result(root, r["id"])["abab"]
    got = [(x["side"], x["value"], x["applied"], x["measure"]["fps"]) for x in ab["segments"]]
    assert got == [("W", "0", "0", 30.0), ("A", "0", "0", 30.0), ("B", "1", "1", 40.0), ("A", "0", "0", 30.0),
                   ("B", "1", "1", 40.0)]
    assert ab["sides"]["B-A"]["fps"] == 10.0 and ab["verdict"]["verdict"] == "KEEP"


def test_abab_sides_follow_the_mark_lines_when_they_disagree_with_place():
    f = dev_abab.Flip({**dev_abab.parse_spec("VICTORY_A=0,1", 2, 10), "warmup": True})
    for i in range(3):
        f.start(i * 12.0, i)
        f.state = "snap"
    for n, v in ((1, "0"), (2, "1"), (3, "0")):
        f.marked(n, v)
    res = f.result()
    assert [(x["side"], x["value"]) for x in res["segments"]] == [("W", "0"), ("B", "1"), ("A", "0")]
    assert any("labelled by the game's mark lines" in w for w in res["verdict"]["why"])


def test_a_bumped_request_beats_aged_ones_and_bumped_ones_go_in_bump_order(tmp_path, monkeypatch):
    """20261130T214233838-coord, bumped 21:44, waited 45+ min behind aged requests queued before it."""
    monkeypatch.setattr(dev_gpud, "AGE_S", 2400.0)
    root = tmp_path / "serve"
    now = time.time()
    aged = submit_at(root, now - 5000, sets={"VICTORY_A": "1"}, priority="diag")
    aged_fps = submit_at(root, now - 4000, sets={"VICTORY_A": "2"})
    late = submit_at(root, now - 60, session=SESSION, priority="fps")
    later = submit_at(root, now - 30, sets={"VICTORY_A": "3"})
    fresh = submit_at(root, now - 10, sets={"VICTORY_A": "4"}, priority="fps")
    assert dev_gpud.bump(root, later["id"])
    assert dev_gpud.bump(root, late["id"])
    order = [r["id"] for _, r in dev_gpud.load_queue(root, now)]
    assert order == [later["id"], late["id"], aged["id"], aged_fps["id"], fresh["id"]]
    assert dev_gpud.bumped_session_first([(None, r) for r in (dev_serve.read_json(
        root / "queue" / f"{late['id']}.json"),)], now)


def test_ccd_split_puts_the_game_on_the_vcache_ccd_and_builds_on_the_other(monkeypatch):
    import contextlib as cl
    import dev_throttle
    # This PC (2026-11-30): L3 96 MB on 0-15, 32 MB on 16-31.
    groups = [(32 << 20, tuple(range(16, 32))), (96 << 20, tuple(range(16)))]
    assert dev_throttle.ccd_cpus(groups) == (tuple(range(16)), tuple(range(16, 32)))
    assert dev_throttle.ccd_cpus([]) == (tuple(range(16)), tuple(range(16, 32))), "no answer: this PC's layout"
    if os.name == "nt":
        found = dev_throttle.l3_groups()
        assert found and all(len(cpus) for _, cpus in found)

    class Proc:
        aff = list(range(32))

        def cpu_affinity(self, cpus=None):
            if cpus is None:
                return list(Proc.aff)
            Proc.aff = list(cpus)
    fake = types.SimpleNamespace(Process=Proc)
    monkeypatch.delenv(dev_throttle.SPLIT_CCD_ENV, raising=False)
    with dev_throttle.game_on_vcache(fake, cpus=(0, 1)) as got:
        assert got is None and Proc.aff == list(range(32)), "off by default"
    monkeypatch.setenv(dev_throttle.SPLIT_CCD_ENV, "1")
    with dev_throttle.game_on_vcache(fake, cpus=tuple(range(16))) as got:
        assert got == tuple(range(16)) and Proc.aff == list(range(16)), "the launcher and game inherit it"
    assert Proc.aff == list(range(32)), "its own affinity back after"
    dev = load_dev()
    seen = []

    @cl.contextmanager
    def aside(cpus, lower):
        seen.append((cpus, lower))
        yield 3
    monkeypatch.setattr(dev.dev_throttle, "builds_aside", aside)
    monkeypatch.setattr(dev.dev_throttle, "game_on_vcache", lambda cpus: cl.nullcontext(cpus))
    monkeypatch.setattr(dev.dev_throttle, "ccd_cpus", lambda: (tuple(range(16)), tuple(range(16, 32))))
    monkeypatch.setattr(dev.dev_throttle, "resume_stale_builds", lambda *a, **k: [])
    monkeypatch.setattr(dev, "builds_free", lambda: True)
    with dev._quiet(types.SimpleNamespace(quiet=False), "gpud"):
        pass
    assert seen == [(tuple(range(16, 32)), False)], "builds at their own priority on CCD1, even with builds free"


def test_fps_freeze_suspends_builds_only_while_an_fps_request_measures_and_always_resumes(monkeypatch):
    import contextlib as cl
    import dev_throttle
    events, t = [], [0.0]

    @cl.contextmanager
    def suspend():
        events.append("suspend")
        try:
            yield 7
        finally:
            events.append("resume")
    fz = dev_throttle.FpsFreeze(None, suspend=suspend, clock=lambda: t[0], out=events.append, max_s=100.0)
    fz.want(False)
    assert events == []
    fz.want(True)
    fz.want(True)
    assert events[0] == "suspend" and "7 build/tool processes suspended" in events[1] and len(events) == 2
    fz.want(False)
    assert events[-1] == "resume"
    fz.want(True)
    t[0] = 150.0
    fz.want(True)
    assert events[-2:] == ["DEV gpud: builds resumed: frozen 100 s (watchdog)", "resume"]
    fz.want(True)
    assert events[-1] == "resume", "not frozen again until the request stops measuring"
    fz.want(False)
    fz.want(True)
    mon = dev_gpud.Monitor(types.SimpleNamespace(job=None), None, commit_free=lambda: None)
    mon.freeze = fz
    mon.close()
    assert events[-1] == "resume", "the launch's end always resumes"
    job = types.SimpleNamespace(req={"abab": {"name": "X"}}, phase="abab", flip=types.SimpleNamespace(state="run"))
    assert dev_gpud.fps_measuring(types.SimpleNamespace(job=job))
    job.flip.state = "snap"
    assert not dev_gpud.fps_measuring(types.SimpleNamespace(job=job))
    pair = types.SimpleNamespace(req={"pair": {"id": "p"}}, phase="measure")
    assert dev_gpud.fps_measuring(types.SimpleNamespace(job=pair))
    plain = types.SimpleNamespace(req={"measure_s": 30}, phase="measure")
    assert not dev_gpud.fps_measuring(types.SimpleNamespace(job=plain)), "only abab and pair"
    monkeypatch.delenv(dev_throttle.FREEZE_ENV, raising=False)
    assert not dev_throttle.freeze_for_fps()


def test_a_timeline_request_folds_whole_when_the_build_can_restart_its_scripts():
    import dev_fold
    kinds = {**KINDS, "VICTORY_SERVE_PAD": "Live", "VICTORY_PAD_SCRIPT": "Restart", "VICTORY_MENU_V2_DRIVE": "Restart"}
    req = _sreq({"VICTORY_B": "1", "VICTORY_PAD_SCRIPT": "A@20+1", "VICTORY_MENU_V2_DRIVE": "40:open;42:shot root"},
                measure_s=0, seconds=60.0, snaps_at=[42.0, 50.0])
    assert dev_fold.fold(req, KINDS) is None, "a build without VICTORY_SERVE_PAD: its own launch"
    f = dev_fold.fold(req, kinds)
    assert "session" not in f and f["set"] == {"VICTORY_B": "1", "VICTORY_SERVE_PAD": "1", "VICTORY_A": "1"}
    assert f["timeline"] == {"pad": "A@20+1", "drive": "40:open;42:shot root", "seconds": 60.0,
                             "snaps_at": [42.0, 50.0]}
    assert dev_fold.fold(_sreq({"VICTORY_PAD_SCRIPT": "A@1+1"}, until="world+20"), kinds) is None
    # Round 12: a non-Live switch, another save or another build stays at boot; the request then shares that launch.
    shared = dev_fold.fold(_sreq({"VICTORY_R": "1", "VICTORY_B": "0", "VICTORY_PAD_SCRIPT": "A@1+1"}, seconds=30.0,
                                 snaps_at=[5.0]), kinds)
    assert shared["session"]["restart"] == {"VICTORY_R": "1"} and shared["session"]["seconds"] == 0.0
    assert shared["session"]["snaps_at"] == [] and shared["set"]["VICTORY_B"] == "0"
    assert shared["timeline"]["snaps_at"] == [5.0] and shared["timeline"]["pad"] == "A@1+1"
    train = Path("t")
    plain = _sreq({"VICTORY_R": "1"}, measure_s=5.0)
    assert dev_gpud.group_key(shared, train) == dev_gpud.group_key(dev_fold.fold(
        _sreq({"VICTORY_R": "1", "VICTORY_B": "1"}), kinds) or plain, train), "one launch for R=1"
    other_save = dev_fold.fold(_sreq({"VICTORY_PAD_SCRIPT": "A@1+1"}, seconds=30.0, save="default_checkpoint"), kinds)
    assert other_save["session"]["save"] == "default_checkpoint" and other_save["timeline"]["seconds"] == 30.0
    own = dev_fold.fold(_sreq({"VICTORY_PAD_SCRIPT": "A@1+1"}, seconds=30.0, build="mine"), kinds, train=False)
    assert own["session"]["build"] == "mine" and own["session"]["restart"] == {}
    back = dev_fold.unfold(f)
    assert back["session"]["restart"]["VICTORY_PAD_SCRIPT"] == "A@20+1" and "timeline" not in back
    assert "VICTORY_SERVE_PAD" not in back["set"]
    assert dev_gpud.estimate_s(f) > 50


def test_a_folded_timeline_request_restarts_its_scripts_and_snaps_from_its_own_start(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    r = dev_serve.make_request("j", None, {"VICTORY_SERVE_PAD": "1"}, 0.0, False, 0.0, 600.0, now=1000.0,
                               settle="none")
    r["timeline"] = {"pad": "A@20+1", "drive": "4:open;6:shot root", "seconds": 12.0, "snaps_at": [5.0]}
    dev_serve.queue_request(root, r)
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    assert s.job.phase == "timeline"
    game.answer()
    assert game.seen[-1] == [f"mark request {r['id']} timeline", "pad A@20+1", "drive 4:open;6:shot root"]
    s.feed("", 35.0)
    assert game.seen[-1][0] == f"mark request {r['id']} timeline", "nothing before 5 s"
    s.feed("", 36.5)
    game.answer()
    assert game.seen[-1] == ["snap"]
    s.feed(saved(png(tmp_path / "snaps" / "snap-0036s-f1.png")), 37.0)
    s.feed("", 40.0)
    assert s.job is not None, "its 12 s run from its start (31 s)"
    s.feed("", 43.5)
    assert s.job is None
    res = result(root, r["id"])
    assert res["ok"] and res["session_snaps"][0]["at_s"] == 5.0 and res["session_snaps"][0]["took_at_s"] == 5.5
    assert Path(res["session_snaps"][0]["path"]).name == "session-5s.png"


def test_the_world_is_up_at_the_games_first_world_frame_line_not_the_first_pacing_window(tmp_path):
    import dev_until
    line = ("2026-11-30T23:26:23.311435Z  INFO victory_gpu::load_rate: shaders from the cache and translated before "
            "the world's first frame cached=15629 translated=0\n")
    from test_dev_serve import server as serve_server
    s, printed = serve_server(tmp_path, ready=False)
    s.feed("loading\n", 20.0)
    assert s.world_at is None
    s.feed("\x1b[2m" + line, 21.5)
    assert s.world_at == 21.5 and "world up at 22s" in printed[-1]
    u = dev_until.Until([dev_until.Cond("world", 10.0)])
    u.feed(line, 21.5)
    assert u.world_at == 21.5


def test_reload_tools_ends_gpud_at_a_launch_boundary_and_starts_it_again_keeping_the_queue(tmp_path, monkeypatch,
                                                                                           capsys):
    reqs = {}
    monkeypatch.setenv(dev_gpud.RELOADED_ENV, "1")  # this process is "a child": no real restart in a test

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), session=SESSION, settle="none")
            serve_some(mon, game)
            return {"boot_s": 28.0}
        if n == 2:
            (root / dev_gpud.RELOAD).write_text("reload")
            serve_some(mon, game)
            reqs["b"] = submit_at(root, time.time(), session=SESSION, settle="none")
            return {"boot_s": 28.0}
        raise AssertionError("no launch after the reload")

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == dev_gpud.RELOAD_RC and len(launches) == 2, out
    assert result(root, reqs["a"]["id"])["ok"], "the launch in hand finished"
    assert (root / "queue" / f"{reqs['b']['id']}.json").exists(), "the queue stays"
    assert json.loads((root / "status.json").read_text())["state"] == "stopped", "a new gpud may start at once"
    assert not (root / dev_gpud.RELOAD).exists()
    calls = []
    rcs = iter([dev_gpud.RELOAD_RC, 0])
    got = dev_gpud.run_reloading(lambda: dev_gpud.RELOAD_RC, ["dev.py", "gpud"], out=lambda s: None,
                                 call=lambda cmd, env: (calls.append(env[dev_gpud.RELOADED_ENV]), next(rcs))[1], env={})
    assert got == 0 and calls == ["1", "1"], "started again until one ends otherwise"
    assert dev_gpud.run_reloading(lambda: dev_gpud.RELOAD_RC, [], call=None,
                                  env={dev_gpud.RELOADED_ENV: "1"}) == dev_gpud.RELOAD_RC, "a child hands it back"
    assert dev_gpud.run_reloading(lambda: 0, [], env={}) == 0


def test_coordinator_requests_for_a_job_are_capped_per_job_and_shown_by_job(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)
    monkeypatch.setattr(dev, "JOB", "coord")
    for _ in range(dev_serve.QUEUE_FOR_JOB):
        assert dev.main(["ask", "--teleport=1,2,3", "--for", "heappass", "--submit"]) == 0
    capsys.readouterr()
    assert dev.main(["ask", "--teleport=1,2,3", "--for", "heappass", "--submit"]) == 1
    assert "4 requests for heappass queued already" in capsys.readouterr().out
    assert dev.main(["ask", "--teleport=1,2,3", "--for", "modux", "--submit"]) == 0
    assert dev.main(["ask", "--teleport=1,2,3", "--submit"]) == 0, "untagged coordinator requests stay free"
    q = [r for _, r in dev_gpud.load_queue(root)]
    assert sum(1 for r in q if r.get("for") == "heappass") == 4 and all(r["job"] == "coord" for r in q)
    line = dev_gpud.queue_by_job(dev_gpud.etas(root, None, worktree(tmp_path / "train")))
    assert line.startswith("queue by job: coord for heappass 4 (oldest") and "coord for modux 1" in line


def test_a_timeline_request_with_a_restart_only_switch_shares_that_switchs_group_launch(tmp_path, monkeypatch, capsys):
    """Round 12: a group launch serves every request that can share it, timeline requests too."""
    import dev_warm
    reqs, seen = {}, []
    kinds = {**KINDS, "VICTORY_SERVE_PAD": "Live", "VICTORY_PAD_SCRIPT": "Restart"}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            table = tmp_path / "train" / dev_warm.SETTINGS_TABLE
            table.parent.mkdir(parents=True, exist_ok=True)
            table.write_text("".join(f'    Info {{ name: "{k}", group: "G", apply: Apply::{v}, expert: false }},\n'
                                     for k, v in kinds.items()))
            reqs["m"] = submit_at(root, time.time(), settle="none", measure=5,
                                  session={**SESSION, "restart": {"VICTORY_R": "1"}})
            reqs["t"] = submit_at(root, time.time(), settle="none", snap=False, session={
                **SESSION, "restart": {"VICTORY_R": "1", "VICTORY_PAD_SCRIPT": "A@1+1"}, "seconds": 4.0})
            serve_some(mon, game, n=2)
            return {"boot_s": 20.0}
        if n == 2:
            serve_some(mon, game, n=14)
            seen.extend(game.seen)
            return {"boot_s": 20.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 20.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert [x["restart"] for x in launches][:3] == [None, "1", None], "both in the one R=1 launch"
    m, t = (result(root, reqs[k]["id"]) for k in ("m", "t"))
    assert m["ok"] and t["ok"] and m["log"] == t["log"], out
    assert any("pad A@1+1" in x for x in seen) and t["phases_s"].get("timeline", 0) >= 4.0


def test_each_boot_records_its_dstorage_rate_and_disk_writes_and_status_sums_them(tmp_path, monkeypatch):
    import dev_gpudstat
    import dev_throttle
    from test_dev_serve import server as serve_server
    io = iter([(0, 0), (40 * 10**6, 2000 * 10**6)])
    monkeypatch.setattr(dev_gpud, "_disk_io", lambda: next(io))
    s, _ = serve_server(tmp_path, ready=False)
    mon = dev_gpud.Monitor(s, None, commit_free=lambda: None)
    mon.freeze_boot = True
    events = []

    class Ctx:
        def __enter__(self):
            events.append("suspend")
            return 3

        def __exit__(self, *a):
            events.append("resume")
    mon.freeze = dev_throttle.FpsFreeze(None, suspend=Ctx, out=lambda s: None)
    ds = "INFO victory_hle::modules::dstorage: dstorage: last 1.8 s requests=2511 mb_per_s={} busy_workers=1\n"
    mon.feed(ds.format(52.0) + ds.format(60.0), 10.0)
    assert events == ["suspend"], "builds frozen while the game boots (opt-in)"
    mon.feed(ds.format(66.0) + "INFO x: shaders from the cache and translated before the world's first frame "
             "cached=1 translated=0\n", 40.0)
    assert events == ["suspend", "resume"], "resumed at the world"
    assert mon.boot == {"world_s": 40.0, "dstorage_mbs": 60.0, "disk_write_mbs": 50.0, "disk_read_mbs": 1.0,
                        "read_slowest_ms": None, "others_cores": None, "top_other": None, "free_gb_min": None}
    root = tmp_path / "serve"
    now = time.time()
    rows = [{"kind": "boot", "t": now - 60, "world_s": w, "dstorage_mbs": m, "disk_write_mbs": x}
            for w, m, x in ((20, 240, 30), (21, 210, 25), (19, 230, 40), (65, 52, 400), (150, 0, 600))]
    (root / "history.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    line = dev_gpudstat.boot_lines(root, now)[0]
    assert line.startswith("last 6 h boots: 5, world_s p50 21 p90 150; slow (>35 s) 2, 2 of them reading dstorage")
    assert "fast 230 slow 26" in line and "disk writes MB/s fast 30 slow 500" in line
    monkeypatch.delenv(dev_throttle.FREEZE_BOOT_ENV, raising=False)
    assert not dev_throttle.freeze_for_boot()


def test_a_game_that_stops_presenting_ends_the_launch_fails_the_request_and_counts_a_crash(tmp_path, monkeypatch,
                                                                                         capsys):
    """gpud_14 (2026-12-01 01:05): per-frame lines stopped, gpud served abab segments into it for 4 minutes."""
    monkeypatch.setattr(dev_gpud, "FROZEN_S", 20.0)
    reqs, seen = {}, {}

    def script(n, mon, game):
        root = mon.server.root
        if n == 1:
            reqs["a"] = submit_at(root, time.time(), settle="none", measure=60)
            mon.feed(window(), 30.0)
            mon.feed(game.answer(), 31.0)
            assert mon.server.job is not None
            for t in (36.0, 41.0):
                mon.feed(pace(), t)
            for t in (50.0, 60.0):
                assert mon.feed("a line that is not a frame\n", t) is None, "under 20 s since the last frame"
            seen["why"] = mon.feed("", 61.5)
            return {"boot_s": 28.0}
        (root / "stop").write_text("stop")
        serve_some(mon, game, n=1)
        return {"boot_s": 27.0}

    rc, root, launches = daemon(tmp_path, monkeypatch, script)
    out = capsys.readouterr().out
    assert rc == 0, out
    assert seen["why"] == "frozen"
    a = result(root, reqs["a"]["id"])
    assert not a["ok"] and "the game stopped presenting: no frame line for 20 s (last at 41 s)" in a["error"]
    assert "gpud_1.log" in a["error"], "with the log path"
    assert "crashed (the game stopped presenting" in out and "crashed 1x" in out
    from test_dev_serve import server as serve_server
    s, _ = serve_server(tmp_path / "boot", ready=False)
    mon = dev_gpud.Monitor(s, None, commit_free=lambda: None)
    assert mon.feed("loading\n", 100.0) is None, "before the world: boot and loading are not watched"


def test_fps_questions_pin_noon_and_a_heading_and_measure_only_once_the_spot_is_steady(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    assert dev.pin_scene("teleport=1,2,3") == "teleport=1,2,3;time=12:00;freeze=1;heading=0"
    assert dev.pin_scene("teleport=1,2,3,90;time=18:00") == "teleport=1,2,3,90;time=18:00"
    assert dev.pin_scene("spot=dock;freeze=1") == "spot=dock;freeze=1;time=12:00"
    assert dev.pin_scene("weapon=x") == "weapon=x" and dev.pin_scene(None) is None
    root = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", root)

    def asked(*argv):
        assert dev.main(["ask", "--teleport=1,2,3", "--submit", *argv]) == 0
        rid = capsys.readouterr().out.strip().splitlines()[-1]
        q = root / "queue" / f"{rid}.json"
        script = json.loads(q.read_text())["script"]
        q.unlink()
        return script
    assert asked("--measure", "30").endswith("time=12:00;freeze=1;heading=0")
    assert asked() == "teleport=1,2,3", "a visual question is left as asked"
    assert asked("--measure", "30", "--no-pin") == "teleport=1,2,3"
    from test_dev_serve import server as serve_server
    s, _ = serve_server(tmp_path / "s")
    game = Game(tmp_path / "s" / "serve")
    r = submit(tmp_path / "s" / "serve", settle="none", measure=10)
    s.feed(window(), 30.0)
    ds = "INFO victory_hle::modules::dstorage: dstorage: last 1.8 s requests=900 mb_per_s={} busy_workers=1\n"
    s.feed(ds.format(180.0) + game.answer(), 31.0)
    assert s.job.phase == "steady", "streaming 180 MB/s: not measured yet"
    s.feed(ds.format(150.0), 33.0)
    s.feed(ds.format(4.0), 35.0)
    assert s.job.phase == "steady"
    s.feed("", 36.1)
    game.answer()
    assert s.job.phase == "measure" and s.job.result["steady_wait_s"] == 5.1, "3 s after the last busy line"
    s.feed("INFO victory_gpu::pipeline: shader translated stage=pixel hash=1\n" + pace(), 41.0)
    s.feed(pace(), 46.0)
    s.feed("", 47.0)
    res = result(tmp_path / "s" / "serve", r["id"])
    assert res["ok"] and res["measure_busy"] == {"translated": 1, "streaming_lines": 0}


def test_the_boot_facts_read_the_coloured_game_log_and_name_what_loaded_the_machine(tmp_path, monkeypatch):
    """gpud's boot lines said dstorage_mbs null for every boot: the game log's ANSI colours hid the dstorage line.
    gpud_9 (2026-12-01 00:48, 150 s to the world): a python at 21-23 cores, dstorage's slowest read 4.8 s."""
    import dev_gpudstat
    from test_dev_serve import server as serve_server
    monkeypatch.setattr(dev_gpud, "_disk_io", lambda: None)
    s, _ = serve_server(tmp_path, ready=False)
    mon = dev_gpud.Monitor(s, None, commit_free=lambda: None)
    c = "\x1b[2m2026-12-01T00:48:45Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mvictory_hle::modules::dstorage\x1b[0m\x1b[2m:\x1b[0m "
    ds = c + "dstorage: last 1.0 s requests=5382 mb_per_s={} busy_workers=4.02 slowest_ms={} arrays_as_enqueued=0\n"
    load = (c + "machine load: cpu 100% of 32 (ours 2% = 0.8 cores, others 98% = {} cores), clock 116% of nominal; "
            "others by cores: [python {}, rustc 1.5, msedgewebview2 1.4]\n")
    ram = c + "ram line: process working set 11766 MB, private 13256 MB; PC free {} MB, free commit 87186 MB; title\n"
    mon.feed(ds.format(7.7, 4800) + load.format(31.2, 23.5) + ram.format(27703), 10.0)
    mon.feed(ds.format(11.3, 5036) + load.format(30.0, 21.5) + ram.format(26000) + ds.format(20.0, 4000), 20.0)
    mon.feed(c + "shaders from the cache and translated before the world's first frame cached=1 translated=0\n", 150.0)
    assert mon.boot == {"world_s": 150.0, "dstorage_mbs": 11.3, "disk_write_mbs": None, "disk_read_mbs": None,
                        "read_slowest_ms": 4800, "others_cores": 30.6, "top_other": "python 22.5",
                        "free_gb_min": 25.4}
    root = tmp_path / "serve"
    now = time.time()
    rows = [{"kind": "boot", "t": now - 60, "world_s": 20.0, "dstorage_mbs": 230.0, "read_slowest_ms": 40,
             "others_cores": 10.0, "top_other": "rustc 2.0", "free_gb_min": 24.0},
            {"kind": "boot", "t": now - 50, "world_s": 21.0, "dstorage_mbs": 210.0},
            {"kind": "boot", "t": now - 30, **mon.boot}]
    (root / "history.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    line = dev_gpudstat.boot_lines(root, now)[0]
    assert line.endswith("; slowest read ms fast 40 slow 4800, other programs' cores fast 10 slow 31, PC free GB min "
                         "fast 24 slow 25; slow boots led by: python 1"), line


CARD = ("INFO victory_gpu::host: the card's clock per frame: nothing of ours queued {} ms (the card about {}% busy by "
        "this count), 0.1 ms of that while the submitting thread was working\n")


def _card_flip(fps_per_segment, segments=None):
    """A Flip whose segments ran at these card-clock fps (idle ms at 70% busy), no pacing windows."""
    import dev_abab
    f = dev_abab.Flip(dev_abab.parse_spec("VICTORY_A=0,1", segments or len(fps_per_segment), 12))
    t = 0.0
    for fps in fps_per_segment:
        f.start(t, 1)
        f.card_line(CARD.format(1.0, 10), t + 1.0)
        for k in range(3, 12):
            f.card_line(CARD.format(round(1000.0 / fps * 0.3, 4), 70), t + k)
        f.card_line(CARD.format(0.0, 100), t + 11.5)
        f.state = "snap"
        t += 13.0
    return f


def test_abab_judges_each_segment_by_the_card_clock_from_2_s_after_its_change():
    import dev_abab
    f = _card_flip([30, 40, 30, 40])
    res = f.result()
    assert [s["card_fps"] for s in res["segments"]] == [30.0, 40.0, 30.0, 40.0], "the 1 s line and 100% busy left out"
    assert [s["card_n"] for s in res["segments"]] == [9] * 4
    v = res["verdict"]
    assert v["verdict"] == "KEEP" and v["n"] == 2 and v["card_segments"] == 4 and v["se_pct"] == 0.0
    assert "card clock in 4 segments" in res["table"][-1] and "se 0.0%" in res["table"][-1]
    assert not f.extend(), "decided: no more segments"
    # Without card lines a segment falls back on its pacing windows.
    seg = {"side": "A", "measure": {"fps": 31.0}, "card_fps": None}
    assert dev_abab.seg_fps(seg) == 31.0 and dev_abab.seg_fps({**seg, "card_fps": 30.0}) == 30.0


def test_an_abab_undecided_by_noise_gets_two_more_segments_once():
    import dev_abab
    noisy = _card_flip([30, 33, 30, 27])
    assert noisy.extend() and noisy.spec["segments"] == 6 and noisy.more
    assert not noisy.extend(), "once"
    res = _card_flip([30, 33, 30, 27, 30, 33], segments=4)
    res.spec.update(extended=2, segments=6)
    out = res.result()
    assert out["segments_asked"] == 4 and out["extended"] == 2
    assert any("extended by 2 segments" in w for w in out["verdict"]["why"])
    small = _card_flip([30, 30.3, 30, 30.3])
    assert small.result()["verdict"]["verdict"] == "INCONCLUSIVE" and not small.extend(), "within the floor: decided"
    blank = dev_abab.Flip(dev_abab.parse_spec("VICTORY_A=0,1", 2, 12))
    blank.start(0.0, 1)
    blank.start(13.0, 2)
    assert blank.result()["verdict"]["verdict"] == "INVALID" and blank.extend()
    full = _card_flip([30, 33, 30, 27], segments=dev_abab.MAX_SEGMENTS - 1)
    assert not full.extend(), "never past MAX_SEGMENTS"
    assert dev_abab.EXTEND_SE_PCT == 2.75 and (dev_abab.SEGMENTS, dev_abab.SEGMENT_S) == (6, 12.0)


def test_a_serve_abab_extends_by_two_segments_and_reads_the_card_clock(tmp_path):
    root = tmp_path / "serve"
    s = server(tmp_path, root)
    game = Game(root)
    r = abab_req(root, segments=2, segment_s=10.0, settle="none")
    s.feed(window(), 30.0)
    s.feed(game.answer(), 31.0)
    t, n = 31.0, 0
    while s.job is not None and t < 120:
        t += 1
        s.feed(game.answer(), t)
        if game.seen and game.seen[-1] == ["snap"]:
            n += 1
            s.feed(saved(png(tmp_path / "snaps" / f"snap-{n}.png")), t + 0.5)
    assert s.job is None
    marks = [x[0] for x in game.seen if x[0].startswith(f"mark request {r['id']} segment")]
    assert len(marks) == 5, "a warm-up and 2 segments, INVALID (nothing measured): 2 more, then done"
    assert marks[-2:] == [f"mark request {r['id']} segment 4 VICTORY_A=0", f"mark request {r['id']} segment 5 VICTORY_A=1"]
    ab = result(root, r["id"])["abab"]
    assert ab["extended"] == 2 and ab["segments_asked"] == 2 and len(ab["segments"]) == 5


def test_a_quiet_settled_fps_request_measures_without_the_second_gate(tmp_path, monkeypatch):
    from test_dev_serve import server as serve_server
    ds = "INFO victory_hle::modules::dstorage: dstorage: last 1.8 s requests=900 mb_per_s={} busy_workers=1\n"

    def run(sub):
        s, _ = serve_server(tmp_path / sub)
        root = tmp_path / sub / "serve"
        game = Game(root)
        submit(root, settle="streaming", measure=10)
        s.feed(window(), 30.0)
        t = 30.0
        for mbs in [180.0] * 3 + [60.0] * 12:
            t += 1.8
            s.feed(game.answer() + ds.format(mbs), t)
            if s.job.phase not in ("send", "trainer", "settle"):
                break
        assert s.job.result.get("settled"), s.job.result
        return s.job
    job = run("a")
    assert job.phase in ("snap", "measure") and "steady_wait_s" not in job.result, "60 MB/s, quiet by the settle"
    monkeypatch.setenv("ANYXBOXX_GATE_AFTER_QUIET", "1")
    job = run("b")
    assert job.phase in ("snap", "steady"), job.phase


def test_a_fixed_exe_path_runs_every_snapshot_from_one_folder_of_hard_links(tmp_path, monkeypatch):
    bins = tmp_path / "bin"
    a = worktree(tmp_path / "wa", exe=b"exeA")
    b = worktree(tmp_path / "wb", exe=b"exeB")
    snap_a = dev_gpud.snapshot(a, bins, "a")
    snap_b = dev_gpud.snapshot(b, bins, "b")
    (snap_a / "target" / "release" / "victory_engine.dll").write_bytes(b"dll")
    assert dev_gpud.launch_dir(bins, snap_a) == snap_a, "off by default"
    (tmp_path / dev_gpud.FIXED_EXE_FILE).write_text("")
    assert dev_gpud.launch_dir(bins, snap_a) == bins / dev_gpud.RUN_DIR, "a file in the serve folder turns it on"
    (tmp_path / dev_gpud.FIXED_EXE_FILE).unlink()
    monkeypatch.setenv(dev_gpud.FIXED_EXE_ENV, "1")
    run = dev_gpud.launch_dir(bins, snap_a)
    exe = run / "target" / "release" / "victory.exe"
    assert run == bins / dev_gpud.RUN_DIR and os.path.samefile(exe, snap_a / "target" / "release" / "victory.exe")
    assert (run / "target" / "release" / "victory_engine.dll").read_bytes() == b"dll"
    assert not (run / "ready").exists()
    assert dev_gpud.launch_dir(bins, snap_b) == run
    assert exe.read_bytes().startswith(b"exeB") and not (run / "target" / "release" / "victory_engine.dll").exists()
    assert (snap_a / "target" / "release" / "victory.exe").read_bytes().startswith(b"exeA"), "the snapshot untouched"
    assert dev_gpud.prune(bins, set(), n=0) and run.is_dir(), "prune leaves the run folder (no ready file)"
    snap_c = dev_gpud.snapshot(worktree(tmp_path / "wc", exe=b"exeC"), bins, "c")
    monkeypatch.setattr(dev_gpud.os, "link", lambda s, d: (_ for _ in ()).throw(PermissionError("held")))
    monkeypatch.setattr(dev_gpud.shutil, "copy2", lambda s, d: (_ for _ in ()).throw(PermissionError("held")))
    said = []
    assert dev_gpud.launch_dir(bins, snap_c, said.append) == snap_c and "launching from the snapshot" in said[0]


def test_the_boot_line_compares_first_boots_of_a_snapshot_with_later_ones(tmp_path):
    import dev_gpudstat
    root = tmp_path / "serve"
    root.mkdir()
    now = time.time()
    rows = [{"kind": "boot", "t": now - 8 * 3600, "label": "old-1", "world_s": 40.0},
            {"kind": "boot", "t": now - 600, "label": "old-1", "world_s": 21.0},
            {"kind": "boot", "t": now - 500, "label": "new-2", "world_s": 50.0},
            {"kind": "boot", "t": now - 400, "label": "new-2", "world_s": 20.0},
            {"kind": "boot", "t": now - 300, "label": "new-3", "world_s": 24.0, "exe_path": "fixed"}]
    (root / "history.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    line = dev_gpudstat.boot_lines(root, now)[-1]
    assert line == ("  first boot of a snapshot: boots 2, world_s p50 50 (exe from its own path: boots 1, world_s p50 "
                    "50; from the fixed path: boots 1, world_s p50 24); later boots: boots 2, world_s p50 21"), line
