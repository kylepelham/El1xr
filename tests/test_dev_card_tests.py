"""Test runs (they make D3D12 devices on the card) never share the card with a game run:
`dev_throttle.card_tests` / `clear_card_tests`, and their wiring in dev.py and dev_gate."""

import contextlib
import importlib.util
import json
import os
import sys
import threading
import time
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_throttle  # noqa: E402


def load_dev():
    spec = importlib.util.spec_from_file_location("dev", TOOLS / "dev.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_tests_wait_without_a_time_limit_while_a_game_run_holds_the_gpu_lock(tmp_path, monkeypatch):
    marker = dev_throttle.card_marker(tmp_path, 4242)
    held = iter([True] * 50 + [False])
    seen_marker_at_check = []

    def fake_held(_path):
        seen_marker_at_check.append(marker.exists())
        return next(held)

    monkeypatch.setattr(dev_throttle, "held_by_other", fake_held)
    slept = []
    lines = []
    with dev_throttle.card_tests(tmp_path, tmp_path / "gpu.lock", "gate", poll_s=600.0,
                                 sleep=slept.append, out=lines.append, pid=4242) as waited:
        assert marker.exists()
        assert waited >= 0
    # 50 checks under a held lock, each followed by a wait; the marker was there at every check
    # (written before it), and is gone after the tests.
    assert len(slept) == 50 and all(s == 600.0 for s in slept)
    assert all(seen_marker_at_check)
    assert not marker.exists()
    assert any("waiting for the gpu lock" in line for line in lines)
    assert not any("going on" in line for line in lines)


def test_no_marker_is_left_while_waiting(tmp_path, monkeypatch):
    marker = dev_throttle.card_marker(tmp_path, 7)
    states = iter([True, True, False])
    monkeypatch.setattr(dev_throttle, "held_by_other", lambda _p: next(states))
    during_wait = []
    with dev_throttle.card_tests(tmp_path, tmp_path / "gpu.lock", "test",
                                 sleep=lambda _s: during_wait.append(marker.exists()), out=lambda _l: None, pid=7):
        pass
    assert during_wait == [False, False]


def test_a_real_held_gpu_lock_blocks_tests_until_released(tmp_path):
    gpu = tmp_path / "gpu.lock"
    released = threading.Event()
    started = []

    def run_tests():
        with dev_throttle.card_tests(tmp_path, gpu, "gate", poll_s=0.05, out=lambda _l: None):
            started.append(released.is_set())

    with dev_throttle.hold_first_free([gpu], "bench", 5.0):
        t = threading.Thread(target=run_tests)
        t.start()
        time.sleep(0.5)
        assert started == []
        released.set()
    t.join(10)
    assert started == [True]


class Proc:
    def __init__(self, pid, kids=(), cmd=("python", "dev.py", "gate"), created=100.0):
        self.pid, self.kids, self.cmd, self.killed, self.created = pid, list(kids), list(cmd), False, created

    def create_time(self):
        return self.created

    def children(self, recursive=False):
        return list(self.kids)

    def cmdline(self):
        return self.cmd

    def kill(self):
        self.killed = True


class Ps:
    def __init__(self, me, procs):
        self.me, self.procs, self.waited = me, procs, []

    def Process(self, pid=None):  # noqa: N802 (psutil's name)
        pid = self.me if pid is None else pid
        if pid not in self.procs:
            raise ProcessLookupError(pid)
        return self.procs[pid]

    def pid_exists(self, pid):
        return pid in self.procs

    def wait_procs(self, procs, timeout=None):
        self.waited.extend(procs)
        return procs, []


def test_taking_the_gpu_lock_stops_live_test_runs_and_drops_stale_markers(tmp_path):
    test_exe = Proc(11, cmd=("victory_shader-123.exe",))
    gate = Proc(10, kids=[test_exe])
    me = Proc(1)
    ps = Ps(1, {1: me, 10: gate, 11: test_exe})
    folder = tmp_path / dev_throttle.CARD_TESTS_DIR
    folder.mkdir()
    for pid in (10, 99, 1):  # live gate, a dead process's, this process's own
        (folder / str(pid)).write_text(dev_throttle.marker_text("gate", pid, ps), encoding="utf-8")
    lines = []
    stopped = dev_throttle.clear_card_tests(tmp_path, "bench", psutil_module=ps, out=lines.append)
    assert stopped == 1
    assert test_exe.killed and not gate.killed
    assert ps.waited == [test_exe]
    assert sorted(p.name for p in folder.iterdir()) == ["1"]
    entry = json.loads(dev_throttle.preempt_marker(tmp_path, 10).read_text(encoding="utf-8"))
    assert entry["owner"] == 10 and entry["by"] == "bench"
    assert any("stopping the tests of pid 10" in line for line in lines)


def test_no_markers_folder_is_nothing_to_do(tmp_path):
    assert dev_throttle.clear_card_tests(tmp_path, "bench", psutil_module=Ps(1, {1: Proc(1)})) == 0


def test_the_gate_runs_its_checks_inside_the_card_guard(tmp_path, monkeypatch):
    import dev_gate

    order = []

    @contextlib.contextmanager
    def guard():
        order.append("guard in")
        yield
        order.append("guard out")

    def fake_run_all(steps):
        order.append("checks")
        for s in steps:
            s.ok = True
        return steps

    monkeypatch.setattr(dev_gate, "build", lambda _m, _c: dev_gate.Build(True, 0.0, [("victory_formats", "f.exe")]))
    monkeypatch.setattr(dev_gate, "run_all", fake_run_all)
    ok, _b, _f = dev_gate.gate(tmp_path, tmp_path, tmp_path, tmp_path / "gate.log", None,
                               wait_room=lambda: order.append("room"), card_guard=guard)
    assert ok
    assert order == ["room", "guard in", "checks", "guard out"]


def test_dev_gate_and_test_pass_the_card_guard_and_the_gpu_lock_clears_tests(tmp_path, monkeypatch):
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path)
    monkeypatch.setattr(dev, "ensure_coord_dirs", lambda: None)
    monkeypatch.setattr(dev.dev_throttle, "disk_free_gb", lambda _path: 500.0)
    monkeypatch.setattr(dev.dev_throttle, "below_normal_priority", lambda: None)
    monkeypatch.setattr(dev.dev_throttle, "resume_stale_builds", lambda *_a, **_k: None)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path)
    guards = []

    def fake_gate(*args, **kwargs):
        card_guard = args[7] if len(args) > 7 else kwargs["card_guard"]
        with card_guard():
            guards.append(dev_throttle.card_marker(tmp_path, os.getpid()).exists())
        return True, dev.dev_gate.Build(True, 0.0, []), {"wall_s": "0"}

    monkeypatch.setattr(dev.dev_gate, "gate", fake_gate)
    args = type("A", (), {"runs": 1, "crate": None})()
    assert dev.cmd_gate(args) == 0
    assert dev.cmd_test(args) == 0
    assert guards == [True, True]

    cleared = []
    monkeypatch.setattr(dev.dev_throttle, "clear_card_tests", lambda d, tag, out=None: cleared.append((d, tag)))
    with dev.acquire_gpu_lock("bench:x", timeout_s=1.0):
        assert cleared == [(tmp_path, "bench:x")]


def test_while_a_game_run_holds_the_card_a_gate_does_not_wait_and_its_tests_skip_the_card(tmp_path, monkeypatch, capsys):
    dev = load_dev()
    monkeypatch.setattr(dev, "LOCKS_DIR", tmp_path)
    monkeypatch.setattr(dev, "ensure_coord_dirs", lambda: None)
    monkeypatch.setattr(dev.dev_throttle, "disk_free_gb", lambda _path: 500.0)
    monkeypatch.setattr(dev.dev_throttle, "below_normal_priority", lambda: None)
    monkeypatch.setattr(dev.dev_throttle, "resume_stale_builds", lambda *_a, **_k: None)
    monkeypatch.setattr(dev, "DEV_DIR", tmp_path)
    monkeypatch.delenv(dev.NO_CARD_ENV, raising=False)
    monkeypatch.setattr(dev, "wait_for_game_room", lambda _name: None)
    monkeypatch.setenv("ANYXBOXX_SEED", "0")
    held = [True]
    monkeypatch.setattr(dev.dev_throttle, "held_by_other", lambda _p: held[0])
    monkeypatch.setattr(dev.dev_throttle, "card_tests",
                        lambda *a, **k: (_ for _ in ()).throw(AssertionError("waited for the card")))
    seen = []

    def fake_gate(*args, **kwargs):
        with args[7]() as waited:
            seen.append((waited, os.environ.get(dev.NO_CARD_ENV)))
        args[8].update(slot_wait_s=5, build_s=60, room_wait_s=0, card_wait_s=0, tests_s=90, total_s=155)
        return True, dev.dev_gate.Build(True, 0.0, []), {"wall_s": "155"}

    monkeypatch.setattr(dev.dev_gate, "gate", fake_gate)
    args = type("A", (), {"runs": 1, "crate": None, "card": False})()
    assert dev.cmd_gate(args) == 0
    assert seen == [(0.0, "1")] and dev.NO_CARD_ENV not in os.environ, "set for the tests only"
    out = capsys.readouterr().out
    assert "hardware card tests skip" in out
    assert "DEV gate timing: slot_wait_s=5 build_s=60 room_wait_s=0 card_wait_s=0 tests_s=90 total_s=155 card=skipped" in out
    assert "card=skipped" in out.splitlines()[-1] and "WARN" not in out

    # `--card` (train's gate) and a free card: the old guard, hardware tests.
    waited_for = []
    monkeypatch.setattr(dev.dev_throttle, "card_tests", lambda *a, **k: contextlib.nullcontext(waited_for.append(1)))
    args.card = True
    assert dev.cmd_gate(args) == 0
    held[0] = False
    args.card = False
    assert dev.cmd_gate(args) == 0
    assert waited_for == [1, 1] and seen[1:] == [(None, None), (None, None)]


def test_a_slow_gate_names_the_part_that_took_its_time():
    import dev_gate

    lines = dev_gate.timing_lines({"slot_wait_s": 30, "build_s": 2900, "card_wait_s": 0, "tests_s": 80,
                                   "total_s": 3010}, "hardware")
    assert lines[0].startswith("DEV gate timing: slot_wait_s=30 build_s=2900")
    assert lines[1] == ("DEV gate WARN: 50 min, over 10; most of it (48 min) the build (a cold or stale target, "
                        "or a loaded machine)")
    assert len(dev_gate.timing_lines({"total_s": 599}, "skipped")) == 1


def test_the_gate_times_each_part(tmp_path, monkeypatch):
    import dev_gate

    @contextlib.contextmanager
    def guard():
        yield 12.0

    def fake_run_all(steps):
        for s in steps:
            s.ok = True
        return steps

    monkeypatch.setattr(dev_gate, "build", lambda _m, _c: dev_gate.Build(True, 7.0, [("victory_formats", "f.exe")]))
    monkeypatch.setattr(dev_gate, "run_all", fake_run_all)
    times = {}
    dev_gate.gate(tmp_path, tmp_path, tmp_path, tmp_path / "gate.log", None, card_guard=guard, times=times)
    assert times["build_s"] == 7.0 and times["card_wait_s"] == 12.0
    assert set(times) == {"slot_wait_s", "build_s", "room_wait_s", "card_wait_s", "tests_s", "total_s"}


def test_a_marker_whose_pid_was_reused_never_gets_another_program_killed(tmp_path):
    browser_kid = Proc(21, cmd=("chrome.exe", "--type=renderer"))
    browser = Proc(20, kids=[browser_kid], cmd=("chrome.exe",), created=500.0)
    editor = Proc(30, kids=[Proc(31)], cmd=("code.exe",), created=100.0)
    cargo = Proc(40, kids=[Proc(41)], cmd=("python", "tools/other.py"), created=100.0)
    ps = Ps(1, {1: Proc(1), 20: browser, 21: browser_kid, 30: editor, 31: editor.kids[0], 40: cargo,
                41: cargo.kids[0]})
    folder = tmp_path / dev_throttle.CARD_TESTS_DIR
    folder.mkdir()
    # 20: a gate killed hard at create time 100; Windows gave its pid to a browser started at 500.
    (folder / "20").write_text("gate\ncreated=100.0\n", encoding="utf-8")
    # 30, 40: the create time matches but the process does not run tools/dev.py.
    (folder / "30").write_text("gate\ncreated=100.0\n", encoding="utf-8")
    (folder / "40").write_text("gate\ncreated=100.0\n", encoding="utf-8")
    # 50: an old marker without a create time (and no such process): cannot be checked, dropped.
    (folder / "50").write_text("gate\n", encoding="utf-8")
    assert dev_throttle.clear_card_tests(tmp_path, "gpud", psutil_module=ps, out=lambda _l: None) == 0
    assert not any(p.killed for p in (browser, browser_kid, editor, *editor.kids, cargo, *cargo.kids))
    assert list(folder.iterdir()) == [], "stale markers dropped"
    assert not dev_throttle.preempt_marker(tmp_path, 20).exists()


def test_a_waiting_marker_counts_only_while_its_writer_lives(tmp_path):
    folder = tmp_path / dev_throttle.CARD_WAITING_DIR
    folder.mkdir()
    ps = Ps(1, {1: Proc(1), 7: Proc(7, created=300.0), 8: Proc(8, cmd=("chrome.exe",), created=900.0)})
    (folder / "7").write_text(dev_throttle.marker_text("gate", 7, ps), encoding="utf-8")
    (folder / "8").write_text("gate\ncreated=300.0\n", encoding="utf-8")  # pid 8 now another program
    assert dev_throttle.card_waiting(tmp_path, psutil_module=ps) == [7]
    assert sorted(p.name for p in folder.iterdir()) == ["7"], "the reused pid's marker goes"
    assert dev_throttle.marker_created(dev_throttle.marker_text("gate", 7, ps)) == 300.0
