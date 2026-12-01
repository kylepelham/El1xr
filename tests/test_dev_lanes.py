"""Two games on the card (tools/dev_lanes.py, ANYXBOXX_LANES=2): lane 2 serves what measures nothing."""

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
import dev_lanes  # noqa: E402
import dev_serve  # noqa: E402
from test_dev_early import window  # noqa: E402
from test_dev_gpud import submit, worktree  # noqa: E402
from test_dev_serve import Game  # noqa: E402
from test_dev_train import load_dev  # noqa: E402


@pytest.fixture(autouse=True)
def _lanes(monkeypatch):
    monkeypatch.setenv("ANYXBOXX_COMMIT_FLOOR_GB", "0")
    monkeypatch.setattr(dev_gpud, "FROZEN_S", float("inf"))
    monkeypatch.setattr(dev_gpud, "AGE_S", float("inf"))
    monkeypatch.setattr(dev_gpud, "GROUP_HOLD_S", 0.0)
    monkeypatch.setenv(dev_lanes.LANE_ENV, "")
    monkeypatch.setenv(dev_lanes.LANES_ENV, "")
    dev_lanes._seen.clear()
    monkeypatch.setattr(dev_gpud, "_SPAWNER", [None])
    yield
    dev_lanes._seen.clear()


def alive(root: Path, state: str = "serving", pid: int | None = None, **facts) -> None:
    root.mkdir(parents=True, exist_ok=True)
    (root / "status.json").write_text(json.dumps({"pid": pid or os.getpid(), "state": state, "updated": time.time(),
                                                  **facts}), encoding="utf-8")


def test_lane_two_takes_evidence_questions_and_never_fps_boot_or_unsure_ones():
    ok = dev_lanes.lane2_ok
    assert ok({"snap": True}) and ok({"snaps": 8}) and ok({"script": "spawn on"}) and ok({"grep": "mod menu"})
    assert ok({"session": {"snaps_at": [30], "restart": {"VICTORY_SNAP_EVERY_S": "5"}}})
    assert ok({"timeline": {"pad": "LT@1"}}) and ok({"session": {"until": "world+20"}})
    assert not ok({}), "nothing asked for: unsure, lane 1"
    assert not ok({"snap": True, "measure_s": 20}) and not ok({"snap": True, "abab": {"name": "X"}})
    assert not ok({"snap": True, "pair": {"id": "p"}}) and not ok({"snap": True, "session": {"clean_exit": True}})
    assert not ok({"grep": "frame pacing|hitch"}) and not ok({"grep": "world's first frame"})
    assert not ok({"snap": True, "session": {"restart": {"VICTORY_PIPELINE_EAGER": "1"}}}), "a boot question"
    assert ok({"measure_s": 20, "lane": 2}) and not ok({"snap": True, "lane": 1}), "ask --lane decides"


def test_lane_two_shares_the_queue_and_results_and_keeps_its_own_status(tmp_path):
    main = tmp_path / "serve"
    dev_serve.dirs(main)
    root = dev_lanes.setup_lane2(main)
    assert dev_lanes.setup_lane2(main) == root, "again: nothing to do"
    req = submit(main, snap=True)
    assert (root / "queue" / f"{req['id']}.json").exists()
    os.replace(root / "queue" / f"{req['id']}.json", root / "queue" / f"{req['id']}.taken")
    assert (main / "queue" / f"{req['id']}.taken").exists(), "one claim, seen by both lanes"
    with pytest.raises(OSError):
        os.replace(main / "queue" / f"{req['id']}.json", main / "queue" / f"{req['id']}.taken")
    assert dev_lanes.main_root(root) == main and dev_lanes.main_root(main) == main


def test_lane_two_cache_links_lane_one_library_and_relinks_a_new_save(tmp_path):
    src = tmp_path / "cache"
    (src / "shaders" / "00").mkdir(parents=True)
    (src / "shaders" / "00" / "a.bin").write_bytes(b"s")
    (src / "pipelines" / "sampler-order").mkdir(parents=True)
    (src / "pipelines" / "sampler-order" / "x").write_text("o")
    (src / "pipelines" / "host-pipelines.bin").write_bytes(b"lib1")
    (src / "images").mkdir()
    (src / "images" / "victory-image-1.dll").write_bytes(b"dll")
    dest = dev_lanes.lane2_cache(src, tmp_path / "cache_lane2")
    assert (dest / "shaders" / "00" / "a.bin").read_bytes() == b"s"
    lib = dest / "pipelines" / "host-pipelines.bin"
    assert os.path.samefile(lib, src / "pipelines" / "host-pipelines.bin")
    assert (dest / "images" / "victory-image-1.dll").read_bytes() == b"dll"
    assert (dest / "pipelines" / "sampler-order" / "x").read_text() == "o"
    # Lane 2 saves its own: renames over its link, lane 1's file stays.
    (dest / "pipelines" / "mine.tmp").write_bytes(b"lane2")
    os.replace(dest / "pipelines" / "mine.tmp", lib)
    assert (src / "pipelines" / "host-pipelines.bin").read_bytes() == b"lib1"
    # Lane 1 saves a new one: the next launch links it again.
    (src / "pipelines" / "n.tmp").write_bytes(b"lib2")
    os.replace(src / "pipelines" / "n.tmp", src / "pipelines" / "host-pipelines.bin")
    dev_lanes.lane2_cache(src, dest)
    assert lib.read_bytes() == b"lib2" and os.path.samefile(lib, src / "pipelines" / "host-pipelines.bin")


def test_each_lane_sees_its_own_part_of_the_queue(tmp_path, monkeypatch):
    main = tmp_path / "serve"
    dev_serve.dirs(main)
    snap = submit(main, snap=True)
    fps = submit(main, measure=20)
    ids = lambda root: [r["id"] for _, r in dev_gpud.load_queue(root)]  # noqa: E731
    assert ids(main) == [snap["id"], fps["id"]], "one lane: everything"
    monkeypatch.setenv(dev_lanes.LANES_ENV, "2")
    assert ids(main) == [snap["id"], fps["id"]], "lane 2 not alive: lane 1 serves everything"
    root = dev_lanes.setup_lane2(main)
    alive(root, "lane 2 idle: nothing queued for lane 2")
    dev_lanes._seen.clear()
    assert ids(main) == [fps["id"]], "lane 2 takes requests: lane 1 leaves it its own"
    (main / "queue" / f"{fps['id']}.json").unlink()
    assert ids(main) == [snap["id"]], "nothing else for lane 1: it serves lane 2's too"
    alive(root, "lane 2 paused: lane 1 hands the card to card tests")
    dev_lanes._seen.clear()
    assert ids(main) == [snap["id"]]
    monkeypatch.setenv(dev_lanes.LANE_ENV, "2")
    fps = submit(main, measure=20)
    assert ids(root) == [snap["id"]], "lane 2: never an fps question"


def test_neither_lane_launches_the_group_the_other_serves(tmp_path, monkeypatch):
    main = tmp_path / "serve"
    dev_serve.dirs(main)
    train = worktree(tmp_path / "train")
    monkeypatch.setattr(dev_gpud, "_TRAIN", [train])
    sess = {"build": "train", "save": "house_spawn", "restart": {"VICTORY_R": "1"}, "until": "", "seconds": 0.0}
    a = submit(main, snap=True, session=sess)
    b = submit(main, snap=True, session={**sess, "restart": {"VICTORY_R": "2"}})
    key = dev_gpud._key_list(dev_gpud.group_key(a, train))
    root = dev_lanes.setup_lane2(main)
    monkeypatch.setenv(dev_lanes.LANE_ENV, "2")
    alive(main, "serving", session={"kind": "group", "key": key})
    assert [r["id"] for _, r in dev_gpud.load_queue(root)] == [b["id"]]
    monkeypatch.setenv(dev_lanes.LANE_ENV, "")
    monkeypatch.setenv(dev_lanes.LANES_ENV, "2")
    alive(root, "serving", session={"kind": "group", "key": key})
    dev_lanes._seen.clear()
    assert [r["id"] for _, r in dev_gpud.load_queue(main)] == [b["id"]]


def test_lane_one_pauses_lane_two_and_waits_for_its_game_to_end(tmp_path):
    main = tmp_path / "serve"
    root = dev_lanes.setup_lane2(main)
    alive(root, "serving")
    seen = []

    def sleep(_s):
        seen.append(dev_lanes.paused(root))
        if len(seen) == 3:
            alive(root, "lane 2 paused: lane 1 hands the card to card tests")

    clock = iter(range(0, 1000, 2))
    waited = dev_lanes.pause_lane2(main, out=lambda line: None, sleep=sleep, clock=lambda: next(clock))
    assert seen == [True, True, True] and waited > 0
    assert not dev_lanes.lane2_taking(main, ttl_s=0)
    dev_lanes.resume_lane2(main)
    assert not dev_lanes.paused(root)


def test_lane_two_holds_until_its_work_is_queued_and_stops_when_lane_one_goes(tmp_path, monkeypatch):
    main = tmp_path / "serve"
    dev_serve.dirs(main)
    root = dev_lanes.setup_lane2(main)
    monkeypatch.setenv(dev_lanes.LANE_ENV, "2")
    alive(main, "serving")
    states = []

    def sleep(_s):
        states.append((json.loads((root / "status.json").read_text()))["state"])
        if len(states) == 1:
            submit(main, measure=20)
        elif len(states) == 2:
            submit(main, snap=True)

    assert dev_gpud._lane2_hold(root, main, os.getpid(), {}, 0, sleep=sleep) is None
    assert states == ["lane 2 idle: nothing queued for lane 2"] * 2
    alive(main, "serving", pid=os.getpid() + 1)
    assert "started again" in dev_gpud._lane2_hold(root, main, os.getpid(), {}, 0, sleep=sleep)
    monkeypatch.setattr(dev_gpud, "pid_running", lambda pid: False)
    alive(main, "serving", pid=1234)
    assert "ended" in dev_gpud._lane2_hold(root, main, 1234, {}, 0, sleep=sleep)


def test_lane_one_recovers_only_its_own_requests_while_lane_two_lives(tmp_path):
    main = tmp_path / "serve"
    dev_serve.dirs(main)
    root = dev_lanes.setup_lane2(main)
    mine, theirs = submit(main, snap=True), submit(main, snap=True)
    for r in (mine, theirs):
        os.replace(main / "queue" / f"{r['id']}.json", main / "queue" / f"{r['id']}.taken")
    dev_lanes.mark_held(root, theirs["id"])
    alive(root, "serving")
    assert dev_gpud.recover(main, skip=dev_lanes.held_by_lane2(main)) == [mine["id"]]
    assert (main / "queue" / f"{theirs['id']}.taken").exists()
    assert dev_gpud.recover(main, only=set(dev_lanes.clear_held(root))) == [theirs["id"]]


def test_the_spawner_starts_lane_two_once_and_gives_up_after_a_few(tmp_path, monkeypatch):
    main = tmp_path / "serve"
    dev_serve.dirs(main)
    started = []

    class Proc:
        pid = 7

        def __init__(self):
            self.rc = None

        def poll(self):
            return self.rc

    def popen(cmd, env, log):
        started.append((cmd, env[dev_lanes.LANE_ENV]))
        log.close()
        return Proc()

    t = [0.0]
    sp = dev_lanes.Spawner(main, tmp_path / "dev" / "lane2.out", argv=["tools/dev.py", "gpud", "--train", "T"],
                           popen=popen, clock=lambda: t[0], out=lambda line: None)
    assert not sp.ensure(), "ANYXBOXX_LANES unset: never"
    monkeypatch.setenv(dev_lanes.LANES_ENV, "2")
    assert sp.ensure() and started[0][0][-4:] == ["--train", "T", "--lane", "2"] and started[0][1] == "2"
    assert not sp.ensure(), "its process still runs"
    for _ in range(dev_lanes.SPAWN_MAX + 1):
        sp.proc.rc = 1
        t[0] += dev_lanes.SPAWN_GAP_S
        sp.ensure()
    assert len(started) == dev_lanes.SPAWN_MAX and sp.gave_up


def test_the_lane_two_gpud_serves_its_requests_in_its_own_folder_without_the_gpu_lock(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    main = tmp_path / "serve"
    monkeypatch.setattr(dev, "SERVE_DIR", main)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path / "dev")
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path / "locks")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "local"))
    (tmp_path / "local" / "victory" / "cache" / "pipelines").mkdir(parents=True)
    train = worktree(tmp_path / "train")

    def no_lock(*a, **k):
        raise AssertionError("lane 2 never takes the gpu lock")

    monkeypatch.setattr(dev, "acquire_gpu_lock", no_lock)
    dev_serve.dirs(main)
    (main / "base.env").write_text("VICTORY_KEEP=1\n", encoding="utf-8")
    alive(main, "serving", daemon="gpud")
    snap = submit(main, snap=True)
    fps = submit(main, measure=20)
    launches = []

    def fake_bench(args, overrides, log_path, snap_dir, what):
        assert os.environ[dev_lanes.LANE_ENV] == "2"
        launches.append((overrides, log_path))
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text("x", encoding="utf-8")
        mon = args.monitor
        mon.server.ready = True
        game = Game(main / "lane2")
        t = 30.0
        mon.feed(window(), t)
        for _ in range(60):
            t += 1
            alive(main, "serving", daemon="gpud")
            mon.feed(game.answer(), t)
            if mon.ended or (main / "results" / f"{snap['id']}.json").exists():
                break
        (main / "lane2" / "stop").write_text("stop", encoding="utf-8")
        mon.feed("", t + 1)
        return {"boot_s": 28.0}, 0, 0, 0

    monkeypatch.setattr(dev, "run_bench", fake_bench)
    rc = dev.main(["gpud", "--train", str(train), "--lane", "2"])
    out = capsys.readouterr().out
    assert rc == 0, out
    assert len(launches) == 1, out
    overrides, log_path = launches[0]
    assert Path(overrides["VICTORY_SERVE_DIR"]) == main / "lane2" / "inbox"
    assert Path(overrides["VICTORY_CACHE_DIR"]) == tmp_path / "local" / "victory" / "cache_lane2"
    assert overrides["VICTORY_KEEP"] == "1", "lane 1's base.env"
    assert log_path.parent == tmp_path / "dev" / "lane2"
    res = json.loads((main / "results" / f"{snap['id']}.json").read_text())
    assert res["ok"], json.dumps(res)[:1500]
    assert (main / "queue" / f"{fps['id']}.json").exists(), "the fps question waits for lane 1"
    assert (main / "lane2" / "history.jsonl").exists() and json.loads((main / "status.json").read_text())["state"] == \
        "serving", "lane 1's status untouched"
    assert "DEV gpud lane 2 PASS launches=1" in out
    assert dev_lanes.status_line(main).startswith("lane 2: ")


def test_lane_two_launches_only_with_room_for_two_games(monkeypatch):
    """64 GB on this PC: a game's working set is 24.5 GB and 12.5 GB were available beside one game."""
    dev = load_dev()
    monkeypatch.setattr(dev, "builds_free", lambda: True)
    monkeypatch.setattr(dev.dev_throttle, "phys_free_gb", lambda: 20.0)
    with dev._room("gpud"):
        pass
    monkeypatch.setenv(dev_lanes.LANE_ENV, "2")
    with pytest.raises(dev.RoomRefused, match="36 GB"):
        with dev._room("gpud"):
            pass
    monkeypatch.setenv("ANYXBOXX_LANE2_PHYS_GB", "18")
    with dev._room("gpud"):
        pass
